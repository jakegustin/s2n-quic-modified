#!/usr/bin/env python3
"""Provider matrix, latency breakdown and where the time goes after offload: figures 16-22
(plain matplotlib defaults).

Input: ../data/rerun-2026-11-19/summary.json, written by prep_rerun.py from the raw logs of
scripts/rerun_all.sh, now scripts/experiment.sh (c6525-25g pair, rustls/aws-lc unless a row says otherwise, one 25 GB connection,
cubic, steady state; D = full offload, A = offload off). Bars are means over 3 runs and the
whiskers are min to max.

Run: python3 prep_rerun.py && python3 make_bottleneck_plots.py
"""
import json
import os
import statistics as st

import matplotlib

matplotlib.use("Agg")
import matplotlib.pyplot as plt

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "..", "figures")
S = json.load(open(os.path.join(HERE, "..", "data", "rerun-2026-11-19", "summary.json")))


def save(fig, name, footnote=None):
    if footnote:
        fig.text(0.01, 0.01, footnote, fontsize=7, va="bottom")
    fig.tight_layout(rect=[0, 0.1, 1, 1] if footnote else None)
    fig.savefig(os.path.join(OUT, name), dpi=150)
    plt.close(fig)
    print("wrote", name)


def mean_err(vals):
    """Mean and the (down, up) distance to the min and max."""
    m = st.mean(vals)
    return m, (m - min(vals), max(vals) - m)


def bars(ax, xs, groups, width, labels=None, fmt="{:.1f}", label_pad=0.0):
    """groups: list of lists of values (one list per bar); draws mean bars with min-max whiskers."""
    for x, vals in zip(xs, groups):
        m, (lo, hi) = mean_err(vals)
        ax.bar(x, m, width, yerr=[[lo], [hi]], capsize=3)


def mean(path_vals, key):
    return st.mean(v[key] for v in path_vals)


# --- 16: how busy is each thread in D ---------------------------------------------------------
def fig16():
    ep = S["endpoint_stats"]
    cs = S["crypto_stats"]
    labels = ["endpoint\n(wake to sleep)", "IO task crypto\nsection", "crypto worker\nbusy"]
    sender = [mean(ep["D|client"], "busy"), mean(cs["tx"], "section_pct_of_wall"), mean(cs["tx"], "worker_busy_pct")]
    receiver = [mean(ep["D|server"], "busy"), mean(cs["rx"], "section_pct_of_wall"), mean(cs["rx"], "worker_busy_pct")]
    x = range(len(labels))
    w = 0.38
    fig, ax = plt.subplots(figsize=(7.5, 4.5))
    ax.bar([i - w / 2 for i in x], sender, w, label="sender (client)")
    ax.bar([i + w / 2 for i in x], receiver, w, label="receiver (server)")
    for i in x:
        ax.text(i - w / 2, sender[i] + 1, f"{sender[i]:.0f}", ha="center")
        ax.text(i + w / 2, receiver[i] + 1, f"{receiver[i]:.0f}", ha="center")
    ax.set_xticks(list(x))
    ax.set_xticklabels(labels)
    ax.set_ylabel("% of wall time")
    ax.set_ylim(0, 100)
    ax.set_title("Run D: the endpoint, not the crypto threads, is the busiest")
    ax.legend()
    save(
        fig,
        "16_thread_busy_D.png",
        "Endpoint: mean of steady-state 1 s intervals. Crypto rows: cumulative since the task started, so the receiver's\n"
        "include idle time before the transfer and understate its busy share. Mean of 3 runs.",
    )


# --- 17: endpoint busy time, A vs D -----------------------------------------------------------
def fig17():
    ep = S["endpoint_stats"]
    names = ["server A", "server D", "client A", "client D"]
    keys = ["A|server", "D|server", "A|client", "D|client"]
    rx = [mean(ep[k], "receive") for k in keys]
    tx = [mean(ep[k], "transmit_rest") for k in keys]
    us = [mean(ep[k], "ns_per_wakeup") / 1000 for k in keys]
    rate = {c: st.mean(v["gbps"] for v in S["throughput"][f"rustls-awslc|{c}"]) for c in "AD"}
    fig, (ax1, ax2) = plt.subplots(1, 2, figsize=(10, 4.5))
    ax1.bar(names, rx, label="receive")
    ax1.bar(names, tx, bottom=rx, label="transmit + rest")
    for i in range(4):
        ax1.text(i, rx[i] + tx[i] + 1, f"{rx[i] + tx[i]:.0f}%", ha="center")
    ax1.set_ylabel("endpoint busy, % of wall time")
    ax1.set_ylim(0, 100)
    ax1.set_title(f"Endpoint busy (A {rate['A']:.1f} Gbps, D {rate['D']:.1f} Gbps)")
    ax1.legend(loc="upper left")
    ax2.bar(names, us)
    for i in range(4):
        ax2.text(i, us[i] + 2, f"{us[i]:.1f}", ha="center")
    ax2.set_ylabel("busy time per endpoint wakeup (us)")
    ax2.set_title("Cost per wakeup")
    save(fig, "17_endpoint_busy_A_vs_D.png")


# --- 18: IO thread waiting on the crypto worker, per segment ----------------------------------
def fig18():
    cs = S["crypto_stats"]
    rows = {}
    for key, name in (("tx", "TX seal"), ("rx", "RX open")):
        segs = mean(cs[key], "segs_per_batch")
        rows[f"{name} ({segs:.0f} segs/batch)"] = (
            mean(cs[key], "own_ns_per_batch") / segs,
            mean(cs[key], "wait_ns_per_batch") / segs,
        )
    names = list(rows)
    own = [rows[n][0] for n in names]
    wait = [rows[n][1] for n in names]
    fig, ax = plt.subplots(figsize=(7, 4.2))
    ax.bar(names, own, label="own half (IO thread)")
    ax.bar(names, wait, bottom=own, label="waiting for the worker")
    for i in range(len(names)):
        ax.text(i, own[i] + wait[i] + 8, f"wait {wait[i]:.0f} ns", ha="center")
    ax.set_ylabel("ns per segment")
    ax.set_title("Crypto section per packet: waiting on the worker is small")
    ax.set_ylim(0, max(o + w for o, w in zip(own, wait)) * 1.2)
    ax.legend()
    save(fig, "18_worker_wait_per_segment.png")


# --- 19: endpoint profile (inclusive) ---------------------------------------------------------
def fig19():
    fig, (ax1, ax2) = plt.subplots(1, 2, figsize=(13, 5))
    for ax, side, title in (
        (ax1, "server", "Server endpoint (receive)"),
        (ax2, "client", "Client endpoint (transmit)"),
    ):
        rows = S["profile"][side]["items"][::-1]
        names = [r["label"] for r in rows]
        vals = [r["inclusive"] for r in rows]
        ax.barh(names, vals)
        for i, v in enumerate(vals):
            ax.text(v + 0.7, i, f"{v:.1f}%", va="center")
        ax.set_xlim(0, 100)
        ax.set_xlabel("% of endpoint thread samples (inclusive)")
        ax.set_title(title)
    save(
        fig,
        "19_endpoint_profile.png",
        "Run D, frame-pointer perf, one 8 s window per side. Inclusive times nest, so bars overlap and do not add up.\n"
        "The server spends time parked in tokio (epoll_wait), i.e. it is not saturated; the client's KeySet entry mostly "
        "encloses packet building.",
    )


# --- 20: window test --------------------------------------------------------------------------
def fig20():
    w = S["window"]
    keys = [("win150", "default window\n(~3.75 MB)"), ("win2000", "13x larger window\n(~50 MB)")]
    fig, (ax1, ax2) = plt.subplots(1, 2, figsize=(10, 4.5))
    for i, (k, _) in enumerate(keys):
        vals = [r["gbps"] for r in w[k]]
        m, (lo, hi) = mean_err(vals)
        ax1.bar(i, m, yerr=[[lo], [hi]], capsize=4)
        ax1.text(i, m + 0.5, f"{m:.2f}", ha="center")
    ax1.set_xticks([0, 1])
    ax1.set_xticklabels([k[1] for k in keys])
    ax1.set_ylim(0, 14)
    ax1.set_ylabel("server rx rate (Gbps)")
    ax1.set_title("Throughput (3 runs each)")

    xs = [0, 1]
    width = 0.35
    cw = [mean(w[k], "max_cwnd_mb") for k, _ in keys]
    inf = [mean(w[k], "max_inflight_mb") for k, _ in keys]
    ax2.bar([x - width / 2 for x in xs], cw, width, label="cwnd")
    ax2.bar([x + width / 2 for x in xs], inf, width, label="inflight")
    ax2.set_xticks(xs)
    ax2.set_xticklabels([k[1] for k in keys])
    ax2.set_ylabel("MB (median of per-interval max)")
    ax2.set_title("Inflight stays below cwnd")
    ax2.legend()
    save(fig, "20_window_test.png")


# --- 21: provider matrix ----------------------------------------------------------------------
def fig21():
    rows = [
        ("s2n-awslc", "s2n-tls\naws-lc"),
        ("rustls-awslc", "rustls\naws-lc"),
        ("rustls-ring", "rustls\nring"),
        ("rustls-ossl111", "rustls\nOpenSSL 1.1.1"),
    ]
    fig, ax = plt.subplots(figsize=(8.5, 4.8))
    w = 0.38
    for j, (cfg, label) in enumerate((("A", "A: offload off"), ("D", "D: full offload"))):
        for i, (key, _) in enumerate(rows):
            vals = [r["gbps"] for r in S["throughput"][f"{key}|{cfg}"]]
            m, (lo, hi) = mean_err(vals)
            ax.bar(i + (j - 0.5) * w, m, w, yerr=[[lo], [hi]], capsize=3, color=f"C{j}", label=label if i == 0 else None)
            ax.text(i + (j - 0.5) * w, hi + m + 0.2, f"{m:.1f}", ha="center")
    for i, (key, _) in enumerate(rows):
        a = st.mean(r["gbps"] for r in S["throughput"][f"{key}|A"])
        d = st.mean(r["gbps"] for r in S["throughput"][f"{key}|D"])
        ax.text(i, 0.4, f"{d / a:.2f}x", ha="center", color="white", fontweight="bold")
    ax.set_xticks(range(len(rows)))
    ax.set_xticklabels([r[1] for r in rows])
    ax.set_ylabel("server rx rate (Gbps)")
    ax.set_title("Throughput by crypto provider")
    ax.legend()
    save(fig, "21_providers.png")


# --- 22: latency breakdown --------------------------------------------------------------------
def fig22():
    cfgs = [
        ("A", "A baseline"),
        ("B", "B + busy-poll"),
        ("T", "T + IO threads"),
        ("D", "D + offload (2 workers)"),
        ("W", "W offload (1 worker)"),
    ]
    fig, axes = plt.subplots(1, 2, figsize=(12, 4.6), sharey=False)
    for ax, size, title in ((axes[0], "64", "64 B request/response"), (axes[1], "16384", "16 KB request/response")):
        w = 0.38
        for j, (key, name) in enumerate((("p50", "median"), ("p99", "p99"))):
            for i, (c, _) in enumerate(cfgs):
                vals = [r[key] for r in S["latency"][f"{c}|{size}"]]
                m, (lo, hi) = mean_err(vals)
                ax.bar(i + (j - 0.5) * w, m, w, yerr=[[lo], [hi]], capsize=3, color=f"C{j}", label=name if i == 0 else None)
                ax.text(i + (j - 0.5) * w, m + hi + 1, f"{m:.0f}", ha="center", fontsize=8)
        ax.set_xticks(range(len(cfgs)))
        ax.set_xticklabels([c[1] for c in cfgs], rotation=20, ha="right")
        ax.set_ylabel("latency (us)")
        ax.set_title(title)
        ax.set_ylim(0, ax.get_ylim()[1] * 1.12)
        ax.legend(loc="upper right")
    save(fig, "22_latency.png")


if __name__ == "__main__":
    for f in (fig16, fig17, fig18, fig19, fig20, fig21, fig22):
        f()
