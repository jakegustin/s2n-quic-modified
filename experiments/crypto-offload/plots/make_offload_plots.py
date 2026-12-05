#!/usr/bin/env python3
"""Crypto/IO offload prototype (branch crypto-offload, 2026-11-01): figures 11-15 and
tables_offload.md. Plain matplotlib defaults, same conventions as make_plots.py.

Runs (25 GB, one connection, cubic, MTU 1500; endpoint pinned to CPU 4 on both machines):
  A  baseline: offload off (same binary)                       server dir s4-A
  B  Design B: crypto in the RX/TX socket tasks, each on its    s4-B (repeats s4-B2, s4-B3)
     own pinned thread (RX 6, TX 8), cooldown spin 1000
  C  B + 2nd TX seal worker (CPU 2)                             s5-C
  D  B + 2nd worker for TX seal (CPU 9) and RX open (CPU 5)     s5-D

Inputs:
  - server per-second stats:       /mydata/qns-prof/<dir>/server.log
  - server per-thread profiles:    offload_syms_<dir>.tsv (perf report --sort comm,dso,sym)
  - client rates: pasted by the user from the client (hardcoded below)
"""
import statistics

import os
HERE = os.path.dirname(os.path.abspath(__file__))
# inputs (run logs, perf symbol exports) and outputs; override with QNS_DATA / QNS_FIGS
DATA = os.environ.get("QNS_DATA", os.path.join(HERE, "..", "data"))
FIGS = os.environ.get("QNS_FIGS", os.path.join(HERE, "..", "figures"))
import re
import matplotlib
matplotlib.use("Agg")
import matplotlib.pyplot as plt

OUT = FIGS
ROOT = DATA
DPI = 150

RUNS = ["A", "B", "C", "D"]
NAMES = {
    "A": "A: baseline\n(1 thread)",
    "B": "B: crypto+IO\nthreads",
    "C": "C: B + 2nd\nTX worker",
    "D": "D: B + 2nd TX\n& RX workers",
}
SERVER_DIR = {"A": "s4-A", "B": "s4-B", "C": "s5-C", "D": "s5-D"}
# pinned busy cores per endpoint (excluding the NIC softirq core)
CORES = {"A": 1, "B": 3, "C": 4, "D": 5}

# Client Tx rates (Gbps), steady rows pasted by the user
CLIENT_ROWS = {
    "A": [6.97, 6.98, 6.99, 7.00, 6.96, 6.98, 7.01, 6.97, 6.97, 6.89, 6.92, 6.89, 6.91, 6.99,
          6.89, 6.94, 6.91, 6.96, 6.97, 6.95, 6.91, 6.94, 6.97, 6.96, 6.90, 6.91, 6.98],
    "B": [9.09, 9.14, 8.98, 9.11, 9.22, 9.17, 9.21, 9.32, 9.32, 9.17, 9.19, 9.23, 9.24, 9.22,
          9.19, 9.22, 9.20, 9.21, 9.22, 9.22],
    "C": [10.63, 10.36, 10.27, 10.46, 10.36, 10.21, 10.27, 10.20, 10.36, 10.60],
    "D": [11.19, 11.18, 11.08, 11.15, 11.12, 11.10, 11.21, 11.21, 11.09, 11.25],
}

NOCRYPTO_STUB = 10.27      # pinned no-crypto stub run (HANDOFF_Part3), sender rate
PREDICTED = {              # ideal 2-/3-stage speedups from the profile (HANDOFF_Part2 sec 5.1)
    "IO+crypto | protocol (Design B)": 1.54,
    "IO | crypto | protocol (3 stages)": 2.13,
}

# ---------------------------------------------------------------- inputs
def rx_series(run):
    """Per-second server Rx rate in Gbps from qns --stats (skips header, idle and log rows)."""
    out = []
    for line in open(f"{ROOT}/{SERVER_DIR[run]}/server.log"):
        f = line.split("\t")
        if len(f) < 2 or not f[1].endswith("bps") or f[1].startswith("Rx"):
            continue
        v = f[1]
        g = float(v[:-4]) if v.endswith("Gbps") else float(v[:-4]) / 1e3 if v.endswith("Mbps") else 0.0
        out.append(g)
    # drop leading idle seconds before the client started
    while out and out[0] < 1.0:
        out.pop(0)
    while out and out[-1] < 1.0:
        out.pop()
    return out

def steady(series):
    """Median of the transfer without the first 2 s (slow start) and the last partial second."""
    return statistics.median(series[2:-1])

server = {r: rx_series(r) for r in RUNS}
srv = {r: steady(server[r]) for r in RUNS}
cli = {r: statistics.median(CLIENT_ROWS[r]) for r in RUNS}

# ---------------------------------------------------------------- per-thread classification
THREADS = [  # perf comm -> label
    ("s2n-quic-qns", "endpoint (protocol)"),
    ("s2n-quic-rx", "RX IO thread"),
    ("s2n-quic-rxw", "RX crypto worker"),
    ("s2n-quic-tx", "TX IO thread"),
    ("s2n-quic-txw", "TX crypto worker"),
]
CATS = [
    "Crypto (AEAD + header protection)",
    "QUIC protocol logic",
    "memcpy / alloc",
    "Kernel: network / IO",
    "Kernel: syscall entry/exit (incl. empty polls)",
    "Kernel: other",
    "Polling / runtime (spin, tokio, yield)",
    "Other user code",
]
CRYPTO = r"aes|gcm|ghash|aead|CRYPTO|gmult|clmul|chacha|poly1305|seal_short_packet|open_short_packet|OffloadKeyPair|header_key|NegotiatedOffload"
POLL_USER = r"tokio|backtrace28___rust_begin_short_backtrace|Timespec|clock_gettime|sched_yield|asynccancel|atomic_waker|AtomicWaker|Worker.*wait|6worker"
POLL_KERNEL = r"sched|yield|pick_next|update_curr|update_rq_clock|__calc_delta|_raw_spin_lock|schedule|hrtimer|ep_poll"
SYSCALL = r"do_syscall_64|entry_SYSCALL|syscall_return|__fget_light|fpregs|swapgs|prepare_exit|__x86_indirect|aa_sk_perm|exit_to_usermode"
NET = r"copy_user|copy_from_iter|copy_to_iter|skb_datagram|check_object|_copy|csum|udp|ip_|sock_|skb|__dev_queue|dev_hard|mlx|net_tx|net_rx|sendmsg|recvmsg|mmsg|msghdr|rw_copy|iovec|uvector|clear_page|page"

def classify(dso, sym, comm):
    kernel = "kernel" in dso
    worker = comm.endswith("w")
    if kernel:
        if worker or re.search(POLL_KERNEL, sym):
            return "Polling / runtime (spin, tokio, yield)"
        if re.search(SYSCALL, sym):
            return "Kernel: syscall entry/exit (incl. empty polls)"
        if re.search(NET, sym):
            return "Kernel: network / IO"
        return "Kernel: other"
    if re.search(CRYPTO, sym):
        return "Crypto (AEAD + header protection)"
    if re.search(POLL_USER, sym):
        return "Polling / runtime (spin, tokio, yield)"
    if re.search(r"memcpy|memmove|memset|malloc|free|realloc", sym):
        return "memcpy / alloc"
    if re.search(r"s2n_quic|s2n_codec", sym):
        return "QUIC protocol logic"
    return "Other user code"

def thread_split(run):
    """{comm: {category: % of that thread's samples}}"""
    acc = {}
    for line in open(f"{DATA}/offload_syms_{SERVER_DIR[run]}.tsv"):
        f = [x.strip() for x in line.split("\t")]
        if len(f) < 4:
            continue
        pct = float(f[0].rstrip("%"))
        comm, dso, sym = f[1], f[2], f[3]
        cat = classify(dso, sym, comm)
        acc.setdefault(comm, {}).setdefault(cat, 0.0)
        acc[comm][cat] += pct
    out = {}
    for comm, cats in acc.items():
        total = sum(cats.values())
        out[comm] = {c: 100.0 * v / total for c, v in cats.items()}
    return out

splits = {r: thread_split(r) for r in RUNS}

# ---------------------------------------------------------------- fig 11: throughput
fig, ax = plt.subplots(figsize=(8, 4.8))
x = range(len(RUNS))
w = 0.38
b1 = ax.bar([i - w / 2 for i in x], [cli[r] for r in RUNS], w, label="Sender (client) Tx")
b2 = ax.bar([i + w / 2 for i in x], [srv[r] for r in RUNS], w, label="Receiver (server) Rx")
for i, r in enumerate(RUNS):
    top = max(cli[r], srv[r])
    ax.text(i, top + 0.25, f"{srv[r] / srv['A']:.2f}x", ha="center")
ax.axhline(NOCRYPTO_STUB, linestyle="--", linewidth=1, color="gray")
ax.text(-0.45, NOCRYPTO_STUB + 0.15, f"crypto removed entirely (stub): {NOCRYPTO_STUB:.2f}",
        ha="left", va="bottom", color="gray", fontsize=8)
ax.set_xticks(list(x))
ax.set_xticklabels([NAMES[r] for r in RUNS])
ax.set_ylabel("Payload throughput (Gbps)")
ax.set_ylim(0, 13)
ax.set_title("Single-connection throughput with crypto/IO offload")
ax.legend(loc="upper left")
fig.tight_layout()
fig.savefig(f"{OUT}/11_offload_throughput.png", dpi=DPI)
plt.close(fig)

# ---------------------------------------------------------------- fig 12: per second
fig, ax = plt.subplots(figsize=(8, 4.5))
for r in RUNS:
    s = server[r]
    ax.plot(range(1, len(s) + 1), s, marker=".", label=NAMES[r].replace("\n", " "))
ax.set_xlabel("Seconds since start of transfer")
ax.set_ylabel("Server Rx payload rate (Gbps)")
ax.set_ylim(0, 13)
ax.set_title("Per-second receive rate over a 25 GB transfer")
ax.legend(loc="lower center", ncol=2, fontsize=8)
fig.tight_layout()
fig.savefig(f"{OUT}/12_offload_per_second.png", dpi=DPI)
plt.close(fig)

# ---------------------------------------------------------------- fig 13a/13b: where each thread's time goes
import os

# Sender (client) run D profile, exported on the client with
#   perf report --no-children --sort comm,dso,sym --field-separator=$'\t'
CLIENT_D_TSV = f"{DATA}/offload_syms_client-D.tsv"

# The client's run A was not profiled. Baseline row for the sender: the earlier pinned
# baseline client summary (no-crypto experiment, HANDOFF_Part3 sec 3.4), same single-thread setup.
SENDER_BASELINE = {
    "Crypto (AEAD + header protection)": 38.0,
    "QUIC protocol logic": 31.1,
    "memcpy / alloc": 0.9,
    "Kernel: network / IO": 14.3,
    "Kernel: other": 13.2,
    "Other user code": 2.4,
}

def thread_split_file(path):
    acc = {}
    for line in open(path):
        f = [x.strip() for x in line.split("\t")]
        if len(f) < 4:
            continue
        pct = float(f[0].rstrip("%"))
        comm, dso, sym = f[1], f[2], f[3]
        cat = classify(dso, sym, comm)
        acc.setdefault(comm, {}).setdefault(cat, 0.0)
        acc[comm][cat] += pct
    return {comm: {c: 100.0 * v / sum(cats.values()) for c, v in cats.items()}
            for comm, cats in acc.items()}

def breakdown_figure(rows, title, path):
    """rows: list of (label, {category: %}) from top to bottom"""
    rows = rows[::-1]
    fig, ax = plt.subplots(figsize=(10, 4.8))
    left = [0.0] * len(rows)
    for cat in CATS:
        vals = [split.get(cat, 0.0) for _, split in rows]
        ax.barh(range(len(rows)), vals, left=left, label=cat)
        left = [l + v for l, v in zip(left, vals)]
    ax.set_yticks(range(len(rows)))
    ax.set_yticklabels([label for label, _ in rows])
    ax.set_xlim(0, 100)
    ax.set_xlabel("Share of the thread's CPU time (%)")
    ax.set_title(title)
    ax.legend(loc="upper center", bbox_to_anchor=(0.5, -0.15), ncol=2, fontsize=8)
    fig.tight_layout()
    fig.savefig(path, dpi=DPI)
    plt.close(fig)

# which direction carries data on each side (the other direction only carries ACKs)
ROLE = {
    "receiver": {"s2n-quic-tx": " (ACKs only)", "s2n-quic-txw": " (ACKs only)"},
    "sender": {"s2n-quic-rx": " (ACKs only)", "s2n-quic-rxw": " (ACKs only)"},
}

def thread_rows(split, side):
    return [(f"D: {label}{ROLE[side].get(comm, '')}", split[comm])
            for comm, label in THREADS if comm in split]

breakdown_figure(
    [("A: single thread (all work)", splits["A"]["s2n-quic-qns"])] + thread_rows(splits["D"], "receiver"),
    "Receiver (server): where each pinned thread's time goes, baseline vs run D",
    f"{OUT}/13a_offload_threads_receiver.png",
)

client_d = thread_split_file(CLIENT_D_TSV) if os.path.exists(CLIENT_D_TSV) else None
if client_d:
    breakdown_figure(
        [("A: single thread (earlier baseline run)", SENDER_BASELINE)] + thread_rows(client_d, "sender"),
        "Sender (client): where each pinned thread's time goes, baseline vs run D",
        f"{OUT}/13b_offload_threads_sender.png",
    )
else:
    print(f"note: {CLIENT_D_TSV} missing, figure 13b skipped")

# ---------------------------------------------------------------- fig 14: measured vs predicted
labels = ["No-crypto stub\n(ceiling for\ncrypto removal)"] + [NAMES[r] for r in RUNS[1:]]
vals = [NOCRYPTO_STUB / 6.90] + [srv[r] / srv["A"] for r in RUNS[1:]]
fig, ax = plt.subplots(figsize=(8, 4.5))
ax.bar(range(len(vals)), vals)
for i, v in enumerate(vals):
    ax.text(i, v + 0.03, f"{v:.2f}x", ha="center")
for (name, v), style in zip(PREDICTED.items(), ["--", ":"]):
    ax.axhline(v, linestyle=style, linewidth=1, color="gray", label=f"ideal {name}: {v:.2f}x")
ax.axhline(1.0, linewidth=0.8, color="black")
ax.set_xticks(range(len(vals)))
ax.set_xticklabels(labels, fontsize=8)
ax.set_ylabel("Speedup over baseline (receiver rate)")
ax.set_ylim(0, 2.6)
ax.set_title("Measured speedup vs. ideal pipeline predictions")
ax.legend(loc="upper left", fontsize=8)
fig.tight_layout()
fig.savefig(f"{OUT}/14_offload_vs_predicted.png", dpi=DPI)
plt.close(fig)

# ---------------------------------------------------------------- fig 15: cost in cores
fig, ax1 = plt.subplots(figsize=(8, 4.5))
xs = range(len(RUNS))
ax1.bar(xs, [srv[r] / CORES[r] for r in RUNS])
for i, r in enumerate(RUNS):
    ax1.text(i, srv[r] / CORES[r] + 0.15, f"{CORES[r]} core{'s' if CORES[r] > 1 else ''}",
             ha="center")
ax1.set_xticks(list(xs))
ax1.set_xticklabels([NAMES[r] for r in RUNS])
ax1.set_ylabel("Gbps per pinned busy core")
ax1.set_ylim(0, 8)
ax1.set_title("Cost: throughput per pinned core (threads busy-poll)")
fig.tight_layout()
fig.savefig(f"{OUT}/15_offload_cores.png", dpi=DPI)
plt.close(fig)

# ---------------------------------------------------------------- tables
with open(f"{OUT}/tables_offload.md", "w") as t:
    t.write("# Crypto/IO offload prototype: results\n\n")
    t.write("25 GB per run, one connection, cubic, MTU 1500. Endpoint thread pinned to CPU 4 on both "
            "machines. Rates are medians of the steady per-second rows (payload Gbps).\n\n")
    t.write("| Run | Configuration | Client Tx | Server Rx | Speedup | Pinned cores | Gbps/core |\n")
    t.write("|---|---|---|---|---|---|---|\n")
    for r in RUNS:
        t.write(f"| {r} | {NAMES[r].replace(chr(10), ' ')} | {cli[r]:.2f} | {srv[r]:.2f} | "
                f"{srv[r] / srv['A']:.2f}x | {CORES[r]} | {srv[r] / CORES[r]:.2f} |\n")
    t.write(f"\nReference: crypto stubbed out entirely (no-crypto build, pinned): "
            f"{NOCRYPTO_STUB:.2f} Gbps ({NOCRYPTO_STUB / 6.90:.2f}x).\n\n")
    t.write("## Receiver: share of each thread's time, run D (from perf, % of that thread)\n\n")
    comms = [c for c, _ in THREADS if c in splits["D"]]
    t.write("| Category | " + " | ".join(dict(THREADS)[c] for c in comms) + " | A: single thread |\n")
    t.write("|---|" + "---|" * (len(comms) + 1) + "\n")
    for cat in CATS:
        t.write(f"| {cat} | " + " | ".join(f"{splits['D'][c].get(cat, 0.0):.1f}" for c in comms) +
                f" | {splits['A']['s2n-quic-qns'].get(cat, 0.0):.1f} |\n")
    t.write("\nThe busy-polling threads always run at ~100% CPU, so 'Polling / runtime' is spare "
            "capacity, not work. Kernel syscall entry/exit in the IO threads also includes empty "
            "polls. Categories come from a regex over symbol names (+/- a few points).\n")

print("server steady:", {r: round(v, 2) for r, v in srv.items()})
print("client steady:", {r: round(v, 2) for r, v in cli.items()})
for r in ["A", "D"]:
    for comm, cats in splits[r].items():
        top = sorted(cats.items(), key=lambda kv: -kv[1])[:3]
        print(r, comm, [(c.split(" (")[0], round(v, 1)) for c, v in top])
