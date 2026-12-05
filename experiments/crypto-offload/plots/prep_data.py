#!/usr/bin/env python3
"""Turn syms_raw.tsv (perf report) + mpstat.txt into data.json for the report.
Buckets use the same regexes as scripts/legacy/analyze.sh so numbers match the handoff."""
import re, json, sys, collections

import os
HERE = os.path.dirname(os.path.abspath(__file__))
# inputs (run logs, perf symbol exports) and outputs; override with QNS_DATA / QNS_FIGS
DATA = os.environ.get("QNS_DATA", os.path.join(HERE, "..", "data"))
FIGS = os.environ.get("QNS_FIGS", os.path.join(HERE, "..", "figures"))

def bucket(line, kernel):
    if not kernel and line.startswith("_R"):
        p = "::".join(rust_path(line))
        if re.search(r"crypto|aead|cipher|header_protection|aes|gcm", p): return "Crypto"
        if re.search(r"^s2n_quic|^s2n_codec", p): return "QUIC protocol logic"
        if re.search(r"memcpy|memmove|alloc", p): return "memcpy / alloc"
        return "Other user code"
    if kernel:
        if re.search(r"copy_user|copy_from_iter|copy_to_iter|skb_datagram|check_object|_copy|csum|udp_send_skb|ip_|udp_|sock_alloc_send|skb_|__dev_queue|dev_hard|ixgbe|i40e|mlx|net_tx|net_rx|sendmsg|recvmsg|sys_/", line):
            return "Kernel: network / IO"
        return "Kernel: other"
    if re.search(r"aes|gcm|ghash|aead|CRYPTO|gmult|clmul|protect|chacha|poly1305", line): return "Crypto"
    if re.search(r"memcpy|memmove|memset|malloc|free|alloc", line): return "memcpy / alloc"
    if re.search(r"s2n_quic|s2n_codec", line): return "QUIC protocol logic"
    return "Other user code"

def idents(sym):
    """Crude Rust v0 demangle: pull length-prefixed identifiers in order,
    skipping crate-hash (Cs..._) and back-reference (B.._) tokens."""
    out, i = [], 0
    skip = re.compile(r"(?:C[sc][0-9A-Za-z]*_|B[0-9A-Za-z]*_|[MXY]s[0-9A-Za-z]*_)")
    num = re.compile(r"(\d+)")
    while i < len(sym):
        m = skip.match(sym, i)
        if m: i = m.end(); continue
        m = num.match(sym, i)
        if m:
            n = int(m.group(1)); s = sym[m.end():m.end()+n]
            if 0 < n < 60 and len(s) == n and not s.startswith("_") and re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*", s):
                out.append(s); i = m.end() + n; continue
        i += 1
    return out

def rust_path(sym):
    ids = [x for x in idents(sym) if x not in ("std","core","alloc")]
    return ids[:4]

def pretty(sym):
    if not sym.startswith("_R"):
        return re.sub(r"^aws_lc_\d+_\d+_\d+_", "", sym).replace(".part.0", "")
    ids = [x for x in idents(sym) if x not in ("std","core","alloc")]
    ids = ids[:1] + [x for x in ids[1:] if not x.startswith("s2n_quic")]
    # drop the generic-argument crates that follow the first path: keep first crate + up to 3 names
    if not ids: return "(rust generic)"
    head = ids[0].replace("s2n_quic_transport", "transport").replace("s2n_quic_core", "core")
    return head + "::" + "::".join(ids[1:4])

rows = []
for ln in open(f"{DATA}/syms_raw.tsv"):
    f = ln.rstrip("\n").split("\t")
    if len(f) < 5: continue
    pct = float(f[1].rstrip("%")); dso, kind, sym = f[2], f[3], f[4]
    kernel = kind == "[k]"
    rows.append(dict(pct=pct, kernel=kernel, dso=dso, raw=sym, name=pretty(sym) if not kernel else sym,
                     bucket=bucket(sym if not kernel else "[k] "+sym, kernel) if kernel else bucket(sym, False)))
tot = collections.Counter()
for r in rows: tot[r["bucket"]] += r["pct"]

# protocol logic by module (second ident = module)
mods = collections.Counter()
for r in rows:
    if r["bucket"] == "QUIC protocol logic" and r["raw"].startswith("_R"):
        ids = [x for x in idents(r["raw"]) if x not in ("std","core","alloc")]
        crate = "transport" if ids and ids[0]=="s2n_quic_transport" else ("core" if ids and ids[0]=="s2n_quic_core" else (ids[0] if ids else "?"))
        mod = ids[1] if len(ids) > 1 else "?"
        mods[f"{crate}::{mod}"] += r["pct"]

# per-CPU utilisation (mpstat average), baseline server
cpus = []
for ln in open(f"{DATA}/baseline/mpstat.txt"):
    if ln.startswith("Average:"):
        p = ln.split()
        if p[1] in ("CPU","all"): continue
        cpus.append(dict(cpu=int(p[1]), usr=float(p[2]), sys=float(p[4]), soft=float(p[7]), idle=float(p[-1])))
json.dump(dict(buckets=dict(tot), top=[{k:v for k,v in r.items() if k!='raw'} for r in rows[:120]], modules=mods.most_common(12), cpus=cpus,
               total_listed=sum(r["pct"] for r in rows)), open(f"{DATA}/data.json","w"), indent=1)
print({k: round(v,1) for k,v in tot.items()}, round(sum(tot.values()),1))
for r in rows[:30]: print(f"{r['pct']:5.2f} {r['bucket'][:12]:12} {r['name'][:80]}")
print(mods.most_common(12))
print(len(cpus), "cpus")
