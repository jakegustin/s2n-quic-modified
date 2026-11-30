#!/usr/bin/env python3
"""Summarise the 2026-11-19 rerun (scripts/rerun_all.sh, now scripts/experiment.sh) into data/rerun-2026-11-19/summary.json.

Input:  RAW (default ../data/rerun-2026-11-19/raw), a copy of /mydata/results/rerun without the
        large perf.data files.
Output: summary.json, read by make_bottleneck_plots.py.
"""
import glob
import json
import os
import re
import statistics as st
from collections import defaultdict

HERE = os.path.dirname(os.path.abspath(__file__))
BASE = os.path.join(HERE, "..", "data", "rerun-2026-11-19")
RAW = os.environ.get("RAW", os.path.join(BASE, "raw"))


def read(path):
    with open(path, errors="ignore") as f:
        return f.read()


# --- throughput (provider matrix) ---------------------------------------------------------------
def throughput():
    out = defaultdict(list)
    for out_file in sorted(glob.glob(f"{RAW}/throughput/*.out")):
        label = os.path.basename(out_file)[:-4]  # e.g. rustls-ring-D-r2
        m = re.match(r"(.+)-([AD])-r(\d+)$", label)
        m2 = re.search(r"window rx rate: ([\d.]+) Gbps", read(out_file))
        if not (m and m2):
            continue
        row, cfg, _ = m.groups()
        client = read(f"{RAW}/throughput/{label}/client.log")
        failed = re.findall(r"(?:sealed|opened)=\d+ failed=(\d+)", client)
        out[f"{row}|{cfg}"].append({"gbps": float(m2.group(1)), "offload_failed": sum(map(int, failed))})
    return out


# --- latency ------------------------------------------------------------------------------------
def latency():
    out = defaultdict(list)
    for f in sorted(glob.glob(f"{RAW}/latency/*.client.log")):
        m = re.match(r"(\w)-(\d+)B-r(\d+)\.client\.log", os.path.basename(f))
        m2 = re.search(r"LATENCY_US n=(\d+) p50=([\d.]+) p99=([\d.]+)", read(f))
        if m and m2:
            out[f"{m.group(1)}|{m.group(2)}"].append({"p50": float(m2.group(2)), "p99": float(m2.group(3))})
    return out


# --- timing stats (S2N_QUIC_OFFLOAD_STATS=1) ----------------------------------------------------
EP = re.compile(
    r"endpoint stats: iters=(\d+) busy=([\d.]+)% \(receive ([\d.]+)%, transmit\+rest ([\d.]+)%\) (\d+)ns/iter"
)


def endpoint_stats():
    """Mean over steady-state 1 s intervals (iters >= 70% of the run's 90th percentile), per run."""
    out = defaultdict(list)
    for cfg in "AD":
        for side in ("server", "client"):
            for f in sorted(glob.glob(f"{RAW}/stats/stats-{cfg}-r*/{'server' if side == 'server' else 'client'}.log")):
                rows = [tuple(map(float, m.groups())) for m in EP.finditer(read(f))]
                if len(rows) < 4:
                    continue
                its = sorted(r[0] for r in rows)
                thresh = 0.7 * its[int(0.9 * (len(its) - 1))]
                keep = [r for r in rows if r[0] >= thresh]
                out[f"{cfg}|{side}"].append(
                    {
                        "intervals": len(keep),
                        "busy": st.mean(r[1] for r in keep),
                        "receive": st.mean(r[2] for r in keep),
                        "transmit_rest": st.mean(r[3] for r in keep),
                        "ns_per_wakeup": st.mean(r[4] for r in keep),
                    }
                )
    return out


BATCH = re.compile(
    r"crypto-offload (tx|rx) stats: batches=(\d+) segs/batch=([\d.]+) own=(\d+)ns/batch wait=(\d+)ns/batch "
    r"\(max (\d+)ns\) crypto-section=([\d.]+)% of task wall"
)
WORKER = re.compile(r"crypto-offload (TX|RX) worker stats: jobs=(\d+) busy=([\d.]+)% of wall \((\d+)ns/job\)")


def crypto_stats():
    """Last (cumulative) line per run: client TX sealer, server RX opener, and their workers."""
    out = defaultdict(list)
    for r in (1, 2, 3):
        for side, kind in (("client", "tx"), ("server", "rx")):
            f = f"{RAW}/stats/stats-D-r{r}/{side}.log"
            if not os.path.exists(f):
                continue
            text = read(f)
            b = [m for m in BATCH.finditer(text) if m.group(1) == kind and int(m.group(2)) >= 100000]
            w = [m for m in WORKER.finditer(text) if m.group(1) == kind.upper() and int(m.group(2)) >= 100000]
            if not (b and w):
                continue
            b, w = b[-1], w[-1]
            out[kind].append(
                {
                    "batches": int(b.group(2)),
                    "segs_per_batch": float(b.group(3)),
                    "own_ns_per_batch": float(b.group(4)),
                    "wait_ns_per_batch": float(b.group(5)),
                    "max_wait_ns": float(b.group(6)),
                    "section_pct_of_wall": float(b.group(7)),
                    "worker_busy_pct": float(w.group(3)),
                    "worker_ns_per_job": float(w.group(4)),
                }
            )
    return out


# --- window test --------------------------------------------------------------------------------
UNITS = {"B": 1, "kB": 1e3, "KB": 1e3, "MB": 1e6, "GB": 1e9}


def size(s):
    m = re.match(r"([\d.]+)\s*([A-Za-z]+)", s)
    return float(m.group(1)) * UNITS[m.group(2)] if m else float("nan")


def udp_rcvbuf_errors(d):
    def load(f):
        lines = read(f).split("\n")
        for h, v in zip(lines[::2], lines[1::2]):
            if h.startswith("Udp:") and "InDatagrams" in h:
                return dict(zip(h.split()[1:], map(int, v.split()[1:])))
        return {}

    b, a = load(f"{d}/snmp.before"), load(f"{d}/snmp.after")
    return a.get("RcvbufErrors", 0) - b.get("RcvbufErrors", 0)


def window():
    out = defaultdict(list)
    for out_file in sorted(glob.glob(f"{RAW}/window/*.out")):
        label = os.path.basename(out_file)[:-4]  # win150-r1
        m = re.match(r"(win\d+)-r\d+$", label)
        m2 = re.search(r"window rx rate: ([\d.]+) Gbps", read(out_file))
        if not (m and m2):
            continue
        rows = []
        for line in read(f"{RAW}/window/{label}/client.log").split("\n"):
            f = line.split("\t")
            if len(f) >= 5 and f[0].endswith("Gbps") and "Rate" not in f[0]:
                rows.append((size(f[2]), size(f[3]), float(f[4])))
        rows = rows[3:-3] if len(rows) > 8 else rows
        out[m.group(1)].append(
            {
                "gbps": float(m2.group(1)),
                "max_cwnd_mb": st.median(r[0] for r in rows) / 1e6,
                "max_inflight_mb": st.median(r[1] for r in rows) / 1e6,
                "lost_per_interval": st.mean(r[2] for r in rows),
                "rcvbuf_errors": udp_rcvbuf_errors(f"{RAW}/window/{label}"),
            }
        )
    return out


# --- profile ------------------------------------------------------------------------------------
def idents(sym):
    """Crude Rust v0 demangle: the length-prefixed identifiers, in order."""
    out, i = [], 0
    skip = re.compile(r"(?:C[sc][0-9A-Za-z]*_|B[0-9A-Za-z]*_|[MXY]s[0-9A-Za-z]*_)")
    num = re.compile(r"(\d+)")
    while i < len(sym):
        m = skip.match(sym, i)
        if m:
            i = m.end()
            continue
        m = num.match(sym, i)
        if m:
            n = int(m.group(1))
            s = sym[m.end() : m.end() + n]
            if 0 < n < 60 and len(s) == n and re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*", s):
                out.append(s)
                i = m.end() + n
                continue
        i += 1
    return [x for x in out if x not in ("std", "core", "alloc")]


# (label, leading identifiers of the symbol); the largest inclusive entry that matches wins
T = "s2n_quic_transport"
SERVER_ITEMS = [
    ("transport::endpoint", [T, "endpoint", "Endpoint"]),
    ("connection_impl::ConnectionImpl", [T, "connection", "connection_impl", "ConnectionImpl"]),
    ("space::application::ApplicationSpace", [T, "space", "application", "ApplicationSpace"]),
    ("stream manager", [T, "stream", "manager", "AbstractStreamManager"]),
    ("ReceiveStream::on_data", [T, "stream", "receive_stream", "ReceiveStream", "on_data"]),
    ("memcpy", ["__memcpy_avx_unaligned_erms"]),
    ("event_loop::select (rx.ready poll)", ["s2n_quic_core", "io", "event_loop", "select", "Select"]),
    ("tokio park (time driver)", ["tokio", "runtime", "time", "Driver", "park_internal"]),
]
CLIENT_ITEMS = [
    ("transport::endpoint", [T, "endpoint", "Endpoint"]),
    ("platform::socket::io::tx::TxQueue", ["s2n_quic_platform", "socket", "io", "tx", "TxQueue"]),
    ("connection::transmission", [T, "connection", "transmission", "ConnectionTransmission"]),
    ("space::application::ApplicationSpace", [T, "space", "application", "ApplicationSpace"]),
    ("crypto::application::keyset::KeySet", ["s2n_quic_core", "crypto", "application", "keyset", "KeySet"]),
    ("transmission::application::Payload", [T, "transmission", "application", "Payload"]),
    ("stream::stream_container", [T, "stream", "stream_container", "StreamContainer"]),
    ("memcpy", ["__memcpy_avx_unaligned_erms"]),
    ("event_loop::select (poll)", ["s2n_quic_core", "io", "event_loop", "select", "Select"]),
    ("SendStream::on_transmit", [T, "stream", "send_stream", "SendStream", "on_transmit"]),
]


def has_prefix(needle, ids):
    return ids[: len(needle)] == needle


def profile():
    out = {}
    for side, items in (("server", SERVER_ITEMS), ("client", CLIENT_ITEMS)):
        entries = []
        for line in read(f"{RAW}/profile/fp-D/{side}-endpoint-inclusive.txt").split("\n"):
            m = re.match(r"\s*([\d.]+)%\s+([\d.]+)%\s+\[(.)\]\s+(\S+)", line)
            if m and m.group(3) == ".":
                sym = m.group(4)
                ids = [sym] if not sym.startswith("_R") else idents(sym)
                entries.append((float(m.group(1)), float(m.group(2)), ids))
        rows = []
        for label, needle in items:
            hits = [e for e in entries if has_prefix(needle, e[2])]
            if hits:
                best = max(hits, key=lambda e: e[0])
                rows.append({"label": label, "inclusive": best[0], "self": best[1]})
        threads = {}
        for line in read(f"{RAW}/profile/fp-D/{side}-by-thread.txt").split("\n"):
            m = re.match(r"\s*([\d.]+)%\s+(\S+)", line)
            if m:
                threads[m.group(2)] = float(m.group(1))
        out[side] = {"items": rows, "share_by_thread": threads}
    return out


def main():
    summary = {
        "throughput": throughput(),
        "latency": latency(),
        "endpoint_stats": endpoint_stats(),
        "crypto_stats": crypto_stats(),
        "window": window(),
        "profile": profile(),
    }
    path = os.path.join(BASE, "summary.json")
    with open(path, "w") as f:
        json.dump(summary, f, indent=1, sort_keys=True)
    print("wrote", path)
    for k, v in summary.items():
        print(k, {kk: (len(vv) if isinstance(vv, list) else "…") for kk, vv in v.items()})


if __name__ == "__main__":
    main()
