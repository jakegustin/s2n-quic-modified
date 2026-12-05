#!/usr/bin/env python3
"""Plots for the s2n-quic single-connection throughput investigation.
Plain matplotlib defaults. Inputs: data.json (from prep_data.py). Outputs: PNGs + tables.md here."""
import json, collections

import os
HERE = os.path.dirname(os.path.abspath(__file__))
# inputs (run logs, perf symbol exports) and outputs; override with QNS_DATA / QNS_FIGS
DATA = os.environ.get("QNS_DATA", os.path.join(HERE, "..", "data"))
FIGS = os.environ.get("QNS_FIGS", os.path.join(HERE, "..", "figures"))
import matplotlib
matplotlib.use("Agg")
import matplotlib.pyplot as plt

OUT = FIGS
D = json.load(open(f"{DATA}/data.json"))
DPI = 150

# ---- 1. CPU time split, receiver (measured here) vs sender (client summary pasted into chat) ----
b = D["buckets"]
recv = collections.OrderedDict([
    ("Crypto", b["Crypto"]),
    ("QUIC protocol logic", b["QUIC protocol logic"]),
    ("Kernel (IO + other)", b["Kernel: network / IO"] + b["Kernel: other"]),
    ("Other (user, memcpy)", b["Other user code"] + b["memcpy / alloc"]),
])
send = collections.OrderedDict([("Crypto", 38), ("QUIC protocol logic", 31),
                                ("Kernel (IO + other)", 27), ("Other (user, memcpy)", 4)])
fig, ax = plt.subplots(figsize=(9, 3))
for row, (lab, d) in enumerate([("Sender (client)", send), ("Receiver (server)", recv)]):
    left = 0
    for i, (k, v) in enumerate(d.items()):
        ax.barh(row, v, left=left, color=f"C{i}", label=k if row == 0 else None)
        if v > 4: ax.text(left + v / 2, row, f"{v:.0f}%", ha="center", va="center", color="white")
        left += v
ax.set_yticks([0, 1]); ax.set_yticklabels(["Sender (client)", "Receiver (server)"])
ax.set_xlabel("% of busiest core's CPU time (self time)"); ax.set_xlim(0, 100)
ax.set_title("Where a single connection's CPU time goes (~6.5 Gbps, 1 connection)")
ax.legend(ncol=4, loc="upper center", bbox_to_anchor=(0.5, -0.25), frameon=False)
fig.tight_layout(); fig.savefig(f"{OUT}/1_cpu_split.png", dpi=DPI); plt.close(fig)

# ---- 2. Hotspot functions (receiver), aggregated by readable name ----
agg = collections.OrderedDict()
for r in D["top"]:
    key = (r["name"], r["bucket"])
    a = agg.setdefault(key, [0.0, 0]); a[0] += r["pct"]; a[1] += 1
items = sorted(agg.items(), key=lambda kv: -kv[1][0])[:15]
bucket_order = ["Crypto", "QUIC protocol logic", "Kernel: network / IO", "Kernel: other", "memcpy / alloc", "Other user code"]
col = {k: f"C{i}" for i, k in enumerate(bucket_order)}
fig, ax = plt.subplots(figsize=(10, 6))
for i, ((name, bk), (pct, n)) in enumerate(items):
    ax.barh(i, pct, color=col[bk])
    ax.text(pct + 0.2, i, f"{pct:.1f}%" + (f"  ({n} symbols)" if n > 1 else ""), va="center", fontsize=8)
ax.set_yticks(range(len(items)))
ax.set_yticklabels([k[0] for k, _ in items], fontsize=8); ax.invert_yaxis()
ax.set_xlabel("% of receiver's CPU time (self time)"); ax.set_xlim(0, 24)
ax.set_title("Top 15 hotspots, receiver (perf record, 8 s, one connection)")
used = [k for k in bucket_order if any(bk == k for (_, bk), _ in items)]
ax.legend(handles=[plt.Rectangle((0, 0), 1, 1, color=col[k]) for k in used], labels=used, loc="lower right")
fig.tight_layout(); fig.savefig(f"{OUT}/2_hotspots.png", dpi=DPI); plt.close(fig)

# ---- 3. Where the QUIC protocol-logic time goes, by module ----
mods = D["modules"][:10]
fig, ax = plt.subplots(figsize=(8, 4))
ax.barh(range(len(mods)), [m[1] for m in mods], color="C1")
for i, m in enumerate(mods): ax.text(m[1] + 0.1, i, f"{m[1]:.1f}%", va="center", fontsize=8)
ax.set_yticks(range(len(mods))); ax.set_yticklabels([m[0] for m in mods]); ax.invert_yaxis()
ax.set_xlabel("% of receiver's CPU time (self time)")
ax.set_title(f"QUIC protocol logic ({b['QUIC protocol logic']:.0f}% total), by module (receiver)")
fig.tight_layout(); fig.savefig(f"{OUT}/3_protocol_modules.png", dpi=DPI); plt.close(fig)

# ---- 4. Per-CPU utilisation, receiver ----
cp = sorted(D["cpus"], key=lambda c: c["cpu"])
x = [c["cpu"] for c in cp]
fig, ax = plt.subplots(figsize=(9, 3.8))
bot = [0] * len(cp)
for i, (key, lab) in enumerate([("usr", "user"), ("sys", "system"), ("soft", "softirq")]):
    v = [c[key] for c in cp]
    ax.bar(x, v, bottom=bot, color=f"C{i}", label=lab)
    bot = [a + b_ for a, b_ in zip(bot, v)]
ax.set_xticks(x); ax.set_xlabel("CPU"); ax.set_ylabel("% busy"); ax.set_ylim(0, 105)
ax.set_title("Per-CPU utilisation, receiver: one connection saturates one core")
ax.legend(loc="upper right")
fig.tight_layout(); fig.savefig(f"{OUT}/4_per_cpu.png", dpi=DPI); plt.close(fig)

# ---- 5. Throughput by configuration ----
cfg = [("1 connection\n(default)", 6.5), ("server\n--multithread", 6.5), ("client\n--multithread", 3.5),
       ("both\n--multithread", 3.5), ("4 processes\n(sum of 4 conns)", 20.6)]
fig, ax = plt.subplots(figsize=(9, 4))
ax.bar(range(len(cfg)), [c[1] for c in cfg])
for i, c in enumerate(cfg): ax.text(i, c[1] + 0.3, f"{c[1]:.1f}", ha="center")
ax.axhline(25, linestyle="--", color="k", linewidth=1); ax.text(len(cfg) - 0.5, 25.4, "NIC line rate 25 Gbps", ha="right")
ax.set_xticks(range(len(cfg))); ax.set_xticklabels([c[0] for c in cfg]); ax.set_ylim(0, 28)
ax.set_ylabel("Throughput (Gbps, as printed by qns)")
ax.set_title("Throughput: more threads in one process hurts, more processes scales")
fig.tight_layout(); fig.savefig(f"{OUT}/5_throughput_configs.png", dpi=DPI); plt.close(fig)

# ---- 6. GSO/GRO ablation (user's earlier measurements) ----
g = [("GSO on\nGRO on", 6.1), ("GSO on\nGRO off", 4.5), ("GSO off\nGRO on", 4.1), ("GSO off\nGRO off", 3.9)]
fig, ax = plt.subplots(figsize=(6.5, 3.8))
ax.bar(range(4), [v for _, v in g])
for i, (_, v) in enumerate(g): ax.text(i, v + 0.1, f"{v:.1f}", ha="center")
ax.set_xticks(range(4)); ax.set_xticklabels([k for k, _ in g]); ax.set_ylim(0, 7.2)
ax.set_ylabel("Throughput (Gbps)")
ax.set_title("Per-packet IO offloads matter (earlier runs, default sysctls)")
fig.tight_layout(); fig.savefig(f"{OUT}/6_gso_gro.png", dpi=DPI); plt.close(fig)

# ---- 7. Ideal pipelining speedup (upper bound = 1 / share of busier stage) ----
splits = [("IO | rest", 1 / (1 - 0.15), 1 / (1 - 0.27)),
          ("IO+crypto | protocol", 1 / 0.54, 1 / 0.65)]
fig, ax = plt.subplots(figsize=(7, 3.8)); w = 0.35
for j, (lab, idx) in enumerate([("Receiver", 1), ("Sender", 2)]):
    vals = [s[idx] for s in splits]
    ax.bar([i + (j - 0.5) * w for i in range(2)], vals, w, label=lab)
    for i, v in enumerate(vals): ax.text(i + (j - 0.5) * w, v + 0.03, f"{v:.2f}x", ha="center")
ax.axhline(1, color="k", linewidth=1)
ax.set_xticks(range(2)); ax.set_xticklabels([s[0] for s in splits]); ax.set_ylim(0, 2.2)
ax.set_ylabel("Ideal speedup vs. today"); ax.legend()
ax.set_title("Upper bound for a 2-stage pipeline (ignores queue / sync costs)")
fig.tight_layout(); fig.savefig(f"{OUT}/7_pipeline_bound.png", dpi=DPI); plt.close(fig)

# ---- tables (markdown) ----
with open(f"{OUT}/tables.md", "w") as f:
    f.write("## CPU time split\n\n| Bucket | Receiver % | Sender % |\n|---|---|---|\n")
    for k in recv: f.write(f"| {k} | {recv[k]:.1f} | {send[k]:.0f} |\n")
    f.write("\n## Top hotspots (receiver)\n\n| Function | Bucket | % |\n|---|---|---|\n")
    for (n, bk), (p, c) in items: f.write(f"| `{n}` | {bk} | {p:.2f} |\n")
    f.write("\n## Single connection vs. multithread (client side)\n\n| | single-thread | --multithread |\n|---|---|---|\n"
            "| Throughput (Gbps) | 6.5 | 3.5 |\n| Busiest core | 100% | ~24% |\n"
            "| Context switches (8 s) | 24 | 330,669 |\n| IPC | 1.8 | 1.32 |\n")
    f.write("\n## Ideal pipeline speedup\n\n| Split | Receiver | Sender |\n|---|---|---|\n")
    for s in splits: f.write(f"| {s[0]} | {s[1]:.2f}x | {s[2]:.2f}x |\n")
print("ok")
