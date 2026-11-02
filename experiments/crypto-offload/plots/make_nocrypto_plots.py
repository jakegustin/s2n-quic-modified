#!/usr/bin/env python3
"""No-crypto ceiling experiment (2026-11-01): figures 8-10 and tables_nocrypto.md.
Plain matplotlib defaults, same conventions as make_plots.py.

Inputs:
  - server runs measured here: /mydata/qns-prof/pin-normal, /mydata/qns-prof/pin-nocrypto
    (server.log per-second stats, perfstat.txt cycles)
  - client numbers pasted by the user from the client's run_client.sh summaries (hardcoded below)
Both ends pinned/unpinned as noted; server qns pinned to CPU 4, softirq on another core.
"""
import re

import os
HERE = os.path.dirname(os.path.abspath(__file__))
# inputs (run logs, perf symbol exports) and outputs; override with QNS_DATA / QNS_FIGS
DATA = os.environ.get("QNS_DATA", os.path.join(HERE, "..", "data"))
FIGS = os.environ.get("QNS_FIGS", os.path.join(HERE, "..", "figures"))
import matplotlib
matplotlib.use("Agg")
import matplotlib.pyplot as plt

OUT = FIGS
ROOT = DATA
DPI = 150
WINDOW_S = 8.0

# ---------------------------------------------------------------- inputs
def cycles(run):
    txt = open(f"{ROOT}/{run}/perfstat.txt").read()
    return float(re.search(r"([\d,]+)\s+cycles", txt).group(1).replace(",", ""))

def rx_series(run):
    """Per-second server Rx rate in Gbps from qns --stats (skips header + idle rows)."""
    out = []
    for line in open(f"{ROOT}/{run}/server.log"):
        f = line.split("\t")
        if len(f) < 2 or not f[1].endswith("bps") or f[1].startswith("Rx"):
            continue
        v = f[1]
        g = float(v[:-4]) if v.endswith("Gbps") else float(v[:-4]) / 1e3 if v.endswith("Mbps") else 0.0
        if g > 1.0:
            out.append(g)
    return out

# Receiver (server, measured here). Rates are the qns payload rate during the capture window.
recv = {
    "normal":   dict(gbps=6.80,  cycles=cycles("pin-normal"),   core_busy=100.0,
                     split=dict(crypto=40.7, proto=39.6, kernel=11.3 + 2.7, other=2.7 + 2.8)),
    "nocrypto": dict(gbps=10.15, cycles=cycles("pin-nocrypto"), core_busy=95.5,
                     split=dict(crypto=1.4,  proto=59.3, kernel=18.5 + 9.6, other=4.3 + 6.8)),
}
# Sender (client, pasted summaries; client not pinned).
send = {
    "normal":   dict(gbps=6.90,  cycles=26_398_579_468, core_busy=100.0,
                     split=dict(crypto=38.0, proto=31.1, kernel=14.3 + 13.2, other=2.4 + 0.9)),
    "nocrypto": dict(gbps=10.27, cycles=26_316_999_139, core_busy=100.0,
                     split=dict(crypto=0.3,  proto=46.6, kernel=23.7 + 20.9, other=2.7 + 5.8)),
}
LABELS = dict(crypto="Crypto (AEAD + header protection)", proto="QUIC protocol logic",
              kernel="Kernel (IO + other)", other="Other (user, memcpy/alloc)")

def cpb(d):  # cycles per payload byte over the 8 s window
    return d["cycles"] / (d["gbps"] * 1e9 / 8 * WINDOW_S)

for side in (recv, send):
    for d in side.values():
        d["cpb"] = cpb(d)

# predicted ceiling = 1 / (1 - crypto share) of the normal run
pred = {name: 1 / (1 - s["normal"]["split"]["crypto"] / 100) for name, s in (("Sender", send), ("Receiver", recv))}
meas = {"Sender": send["nocrypto"]["gbps"] / send["normal"]["gbps"],
        "Receiver": recv["nocrypto"]["gbps"] / recv["normal"]["gbps"]}

# ---------------------------------------------------------------- 8. throughput + ceiling
fig, ax = plt.subplots(figsize=(7, 4))
x = [0, 1]
w = 0.35
for i, (name, side) in enumerate((("Sender (client tx)", send), ("Receiver (server rx)", recv))):
    n, c = side["normal"]["gbps"], side["nocrypto"]["gbps"]
    ax.bar(i - w / 2, n, w, color="C0", label="Normal build" if i == 0 else None)
    ax.bar(i + w / 2, c, w, color="C1", label="Crypto stubbed out" if i == 0 else None)
    ax.text(i - w / 2, n - 0.5, f"{n:.1f}", ha="center", va="top", color="white")
    ax.text(i + w / 2, c - 0.5, f"{c:.1f}\n({c / n:.2f}x)", ha="center", va="top", color="white")
    p = n * pred[name.split()[0]]
    ax.hlines(p, i, i + w, linestyles="dashed", color="k",
              label="Predicted from profile: 1/(1-crypto share)" if i == 0 else None)
    ax.text(i + w / 2, p + 0.15, f"predicted {p:.1f} ({p / n:.2f}x)", ha="center", fontsize=8)
ax.set_xticks(x); ax.set_xticklabels(["Sender (client tx)", "Receiver (server rx)"])
ax.set_ylabel("Single-connection payload throughput (Gbps)")
ax.set_ylim(0, 13.5)
ax.set_title("Removing crypto on both ends: 6.9 -> 10.3 Gbps (pinned, MTU 1500)")
ax.legend(ncol=3, loc="upper center", bbox_to_anchor=(0.5, -0.1), frameon=False, fontsize=8)
fig.tight_layout(); fig.savefig(f"{OUT}/8_nocrypto_throughput.png", dpi=DPI); plt.close(fig)

# ---------------------------------------------------------------- 9. cycles per byte by bucket
rows = [("Sender, normal", send["normal"]), ("Sender, no crypto", send["nocrypto"]),
        ("Receiver, normal", recv["normal"]), ("Receiver, no crypto", recv["nocrypto"])]
fig, ax = plt.subplots(figsize=(9, 3.8))
for r, (lab, d) in enumerate(rows):
    left = 0.0
    tot = sum(d["split"].values())
    for i, k in enumerate(LABELS):
        v = d["cpb"] * d["split"][k] / tot
        ax.barh(r, v, left=left, color=f"C{i}", label=LABELS[k] if r == 0 else None)
        if v > 0.25:
            ax.text(left + v / 2, r, f"{v:.2f}", ha="center", va="center", color="white", fontsize=8)
        left += v
    ax.text(left + 0.05, r, f"{d['cpb']:.2f} cycles/B", va="center", fontsize=8)
ax.set_yticks(range(len(rows))); ax.set_yticklabels([r[0] for r in rows]); ax.invert_yaxis()
ax.set_xlabel("CPU cycles per payload byte on the busiest thread (split by self-time share)")
ax.set_xlim(0, 4.6)
ax.set_title("Crypto removed; the rest is protocol logic and kernel IO")
ax.legend(ncol=2, loc="upper center", bbox_to_anchor=(0.5, -0.2), frameon=False, fontsize=8)
fig.tight_layout(); fig.savefig(f"{OUT}/9_nocrypto_cycles_per_byte.png", dpi=DPI); plt.close(fig)

# ---------------------------------------------------------------- 10. per-second server rx
fig, ax = plt.subplots(figsize=(7, 3.5))
for run, lab, col in (("pin-normal", "Normal build", "C0"), ("pin-nocrypto", "Crypto stubbed out", "C1")):
    s = rx_series(run)
    ax.plot(range(1, len(s) + 1), s, marker=".", color=col, label=lab)
ax.set_xlabel("Seconds since first traffic (25 GB transfer)")
ax.set_ylabel("Server rx payload (Gbps)")
ax.set_ylim(0, 12)
ax.set_title("Per-second throughput, single connection, server pinned to CPU 4")
ax.legend(frameon=False, loc="lower right")
fig.tight_layout(); fig.savefig(f"{OUT}/10_nocrypto_per_second.png", dpi=DPI); plt.close(fig)

# ---------------------------------------------------------------- tables
T = []
T.append("# No-crypto ceiling experiment (2026-11-01)\n")
T.append("Both ends ran the same build. Stub = AEAD seal/open and header-protection mask are no-ops "
         "(16-byte zero tag kept). Server qns pinned to CPU 4 (softirq on another core); client not pinned. "
         "25 GB transfer, 8 s capture inside steady state, cubic, GSO+GRO, MTU 1500.\n")
T.append("## Throughput and CPU\n")
T.append("| | Sender normal | Sender no crypto | Receiver normal | Receiver no crypto |")
T.append("|---|---|---|---|---|")
T.append(f"| Payload throughput (Gbps) | {send['normal']['gbps']:.2f} | {send['nocrypto']['gbps']:.2f} | "
         f"{recv['normal']['gbps']:.2f} | {recv['nocrypto']['gbps']:.2f} |")
T.append(f"| Busiest core busy | {send['normal']['core_busy']:.0f}% | {send['nocrypto']['core_busy']:.0f}% | "
         f"{recv['normal']['core_busy']:.0f}% | {recv['nocrypto']['core_busy']:.1f}% |")
T.append(f"| Cycles per payload byte | {send['normal']['cpb']:.2f} | {send['nocrypto']['cpb']:.2f} | "
         f"{recv['normal']['cpb']:.2f} | {recv['nocrypto']['cpb']:.2f} |")
for k in LABELS:
    T.append(f"| {LABELS[k]} | {send['normal']['split'][k]:.1f}% | {send['nocrypto']['split'][k]:.1f}% | "
             f"{recv['normal']['split'][k]:.1f}% | {recv['nocrypto']['split'][k]:.1f}% |")
T.append("\n## Predicted vs measured speedup\n")
T.append("| Side | Predicted 1/(1-crypto) | Measured throughput ratio | Measured cycles/byte ratio |")
T.append("|---|---|---|---|")
for name, side in (("Sender", send), ("Receiver", recv)):
    T.append(f"| {name} | {pred[name]:.2f}x | {meas[name]:.2f}x | "
             f"{side['normal']['cpb'] / side['nocrypto']['cpb']:.2f}x |")
T.append("\nThe receiver had ~4.5% idle time with crypto stubbed out, so the sender (100% busy) "
         "sets the ~10.3 Gbps ceiling.\n")
open(f"{OUT}/tables_nocrypto.md", "w").write("\n".join(T) + "\n")
print("\n".join(T))
