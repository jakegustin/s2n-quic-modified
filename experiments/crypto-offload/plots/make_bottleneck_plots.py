#!/usr/bin/python3

# how to use: SUMMARY=<summary.json from prep_rerun.py> QNS_FIGS=<output dir> python3 make_bottleneck_plots.py
#   draws figures 16-22 (defaults: ../data/rerun-2026-11-19/summary.json and ../figures)
#   bars are means over the runs; whiskers go from the lowest to the highest run
import json
import os
import statistics

import matplotlib
matplotlib.use("Agg")
import matplotlib.pyplot as plt

here = os.path.dirname(os.path.abspath(__file__))
SUMMARY = os.environ.get("SUMMARY", os.path.join(here, "../data/rerun-2026-11-19/summary.json"))
OUT = os.environ.get("QNS_FIGS", os.path.join(here, "../figures"))
os.makedirs(OUT, exist_ok=True)
S = json.load(open(SUMMARY))


# average of one field over a list of runs
def avg(runs, field):
    return statistics.mean(run[field] for run in runs)


# mean of some values, and the whisker lengths down to the lowest and up to the highest
def mean_and_spread(values):
    m = statistics.mean(values)
    return m, [[m - min(values)], [max(values) - m]]


def save(fig, name, footnote=None):
    if footnote:
        fig.text(0.01, 0.01, footnote, fontsize=7, va="bottom")
        fig.tight_layout(rect=[0, 0.1, 1, 1])
    else:
        fig.tight_layout()
    fig.savefig(os.path.join(OUT, name), dpi=150)
    plt.close(fig)
    print("wrote", name)


ep = S["endpoint_stats"]
cs = S["crypto_stats"]
runs = len(ep["D|client"])

# 16: how busy the endpoint, the IO task's crypto section and the crypto worker are in run D
labels = ["endpoint\n(wake to sleep)", "IO task crypto\nsection", "crypto worker\nbusy"]
sender = [avg(ep["D|client"], "busy"), avg(cs["tx"], "section_pct_of_wall"), avg(cs["tx"], "worker_busy_pct")]
receiver = [avg(ep["D|server"], "busy"), avg(cs["rx"], "section_pct_of_wall"), avg(cs["rx"], "worker_busy_pct")]
w = 0.38
fig, ax = plt.subplots(figsize=(7.5, 4.5))
ax.bar([i - w / 2 for i in range(3)], sender, w, label="sender (client)")
ax.bar([i + w / 2 for i in range(3)], receiver, w, label="receiver (server)")
for i in range(3):
    ax.text(i - w / 2, sender[i] + 1, f"{sender[i]:.0f}", ha="center")
    ax.text(i + w / 2, receiver[i] + 1, f"{receiver[i]:.0f}", ha="center")
ax.set_xticks(range(3))
ax.set_xticklabels(labels)
ax.set_ylabel("% of wall time")
ax.set_ylim(0, 100)
ax.set_title("Run D: how busy each thread is")
ax.legend()
save(fig, "16_thread_busy_D.png",
     "Endpoint: mean of steady-state 1 s intervals. Crypto rows: cumulative since the task started, so the receiver's\n"
     f"include idle time before the transfer and understate its busy share. Mean of {runs} run(s).")

# 17: endpoint busy time and busy time per wakeup, A vs D
names = ["server A", "server D", "client A", "client D"]
keys = ["A|server", "D|server", "A|client", "D|client"]
receive = [avg(ep[k], "receive") for k in keys]
transmit = [avg(ep[k], "transmit_rest") for k in keys]
per_wakeup_us = [avg(ep[k], "ns_per_wakeup") / 1000 for k in keys]
rate_a = avg(S["throughput"]["rustls-awslc|A"], "gbps")
rate_d = avg(S["throughput"]["rustls-awslc|D"], "gbps")
fig, (ax1, ax2) = plt.subplots(1, 2, figsize=(10, 4.5))
ax1.bar(names, receive, label="receive")
ax1.bar(names, transmit, bottom=receive, label="transmit + rest")
for i in range(4):
    ax1.text(i, receive[i] + transmit[i] + 1, f"{receive[i] + transmit[i]:.0f}%", ha="center")
ax1.set_ylabel("endpoint busy, % of wall time")
ax1.set_ylim(0, 100)
ax1.set_title(f"Endpoint busy (A {rate_a:.1f} Gbps, D {rate_d:.1f} Gbps)")
ax1.legend(loc="upper left")
ax2.bar(names, per_wakeup_us)
for i in range(4):
    ax2.text(i, per_wakeup_us[i] + 2, f"{per_wakeup_us[i]:.1f}", ha="center")
ax2.set_ylabel("busy time per endpoint wakeup (us)")
ax2.set_title("Cost per wakeup")
save(fig, "17_endpoint_busy_A_vs_D.png")

# 18: the IO thread's own crypto work vs waiting for the crypto worker, per segment
names, own, wait = [], [], []
for kind, name in [("tx", "TX seal"), ("rx", "RX open")]:
    segs = avg(cs[kind], "segs_per_batch")
    names.append(f"{name} ({segs:.0f} segs/batch)")
    own.append(avg(cs[kind], "own_ns_per_batch") / segs)
    wait.append(avg(cs[kind], "wait_ns_per_batch") / segs)
fig, ax = plt.subplots(figsize=(7, 4.2))
ax.bar(names, own, label="own half (IO thread)")
ax.bar(names, wait, bottom=own, label="waiting for the worker")
for i in range(2):
    ax.text(i, own[i] + wait[i] + 8, f"wait {wait[i]:.0f} ns", ha="center")
ax.set_ylabel("ns per segment")
ax.set_ylim(0, max(o + w for o, w in zip(own, wait)) * 1.2)
ax.set_title("Crypto section per packet: own work vs waiting on the worker")
ax.legend()
save(fig, "18_worker_wait_per_segment.png")

# 19: where the endpoint thread spends its time in run D (inclusive profile, both sides)
fig, axes = plt.subplots(1, 2, figsize=(13, 5))
for ax, side, title in [(axes[0], "server", "Server endpoint (receive)"), (axes[1], "client", "Client endpoint (transmit)")]:
    rows = S["profile"][side]["items"][::-1]
    values = [row["inclusive"] for row in rows]
    ax.barh([row["label"] for row in rows], values)
    for i, v in enumerate(values):
        ax.text(v + 0.7, i, f"{v:.1f}%", va="center")
    ax.set_xlim(0, 100)
    ax.set_xlabel("% of endpoint thread samples (inclusive)")
    ax.set_title(title)
save(fig, "19_endpoint_profile.png",
     "Run D, frame-pointer perf, one 8 s window per side. Inclusive times nest, so the bars overlap and do not add up.")

# 20: default flow-control window vs a 13x larger one: throughput, and cwnd vs inflight
win = S["window"]
keys = ["win150", "win2000"]
names = ["default window\n(~3.75 MB)", "13x larger window\n(~50 MB)"]
fig, (ax1, ax2) = plt.subplots(1, 2, figsize=(10, 4.5))
for i, k in enumerate(keys):
    m, spread = mean_and_spread([run["gbps"] for run in win[k]])
    ax1.bar(i, m, yerr=spread, capsize=4)
    ax1.text(i, m + 0.5, f"{m:.2f}", ha="center")
ax1.set_xticks([0, 1])
ax1.set_xticklabels(names)
ax1.set_ylim(0, 14)
ax1.set_ylabel("server rx rate (Gbps)")
ax1.set_title(f"Throughput ({len(win['win150'])} run(s) each)")
w = 0.35
ax2.bar([-w / 2, 1 - w / 2], [avg(win[k], "max_cwnd_mb") for k in keys], w, label="cwnd")
ax2.bar([w / 2, 1 + w / 2], [avg(win[k], "max_inflight_mb") for k in keys], w, label="inflight")
ax2.set_xticks([0, 1])
ax2.set_xticklabels(names)
ax2.set_ylabel("MB (median of per-interval max)")
ax2.set_title("Congestion window vs inflight")
ax2.legend()
save(fig, "20_window_test.png")

# 21: throughput of A and D for each crypto provider, with the D/A speedup
providers = [("s2n-awslc", "s2n-tls\naws-lc"), ("rustls-awslc", "rustls\naws-lc"),
             ("rustls-ring", "rustls\nring"), ("rustls-ossl111", "rustls\nOpenSSL 1.1.1")]
w = 0.38
fig, ax = plt.subplots(figsize=(8.5, 4.8))
for i, (key, _) in enumerate(providers):
    for j, cfg in enumerate(["A", "D"]):
        m, spread = mean_and_spread([run["gbps"] for run in S["throughput"][f"{key}|{cfg}"]])
        label = ["A: offload off", "D: full offload"][j] if i == 0 else None
        ax.bar(i + (j - 0.5) * w, m, w, yerr=spread, capsize=3, color=f"C{j}", label=label)
        ax.text(i + (j - 0.5) * w, m + spread[1][0] + 0.2, f"{m:.1f}", ha="center")
    speedup = avg(S["throughput"][f"{key}|D"], "gbps") / avg(S["throughput"][f"{key}|A"], "gbps")
    ax.text(i, 0.4, f"{speedup:.2f}x", ha="center", color="white", fontweight="bold")
ax.set_xticks(range(len(providers)))
ax.set_xticklabels([p[1] for p in providers])
ax.set_ylabel("server rx rate (Gbps)")
ax.set_title("Throughput by crypto provider")
ax.legend()
save(fig, "21_providers.png")

# 22: idle latency (median and p99) of each configuration, for 64 B and 16 KB
configs = [("A", "A baseline"), ("B", "B + busy-poll"), ("T", "T + IO threads"),
           ("D", "D + offload (2 workers)"), ("W", "W offload (1 worker)")]
w = 0.38
fig, axes = plt.subplots(1, 2, figsize=(12, 4.6))
for ax, size, title in [(axes[0], "64", "64 B request/response"), (axes[1], "16384", "16 KB request/response")]:
    for i, (cfg, _) in enumerate(configs):
        for j, stat in enumerate(["p50", "p99"]):
            m, spread = mean_and_spread([run[stat] for run in S["latency"][f"{cfg}|{size}"]])
            label = ["median", "p99"][j] if i == 0 else None
            ax.bar(i + (j - 0.5) * w, m, w, yerr=spread, capsize=3, color=f"C{j}", label=label)
            ax.text(i + (j - 0.5) * w, m + spread[1][0] + 1, f"{m:.0f}", ha="center", fontsize=8)
    ax.set_xticks(range(len(configs)))
    ax.set_xticklabels([c[1] for c in configs], rotation=20, ha="right")
    ax.set_ylabel("latency (us)")
    ax.set_ylim(0, ax.get_ylim()[1] * 1.12)
    ax.set_title(title)
    ax.legend(loc="upper right")
save(fig, "22_latency.png")
