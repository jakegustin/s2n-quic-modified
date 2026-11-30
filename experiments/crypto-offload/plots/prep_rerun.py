#!/usr/bin/python3

# how to use: RAW=<experiment ROOT> SUMMARY=<output file> python3 prep_rerun.py
#   reads the throughput, latency, stats, window and profile phases of scripts/experiment.sh and writes one
#   summary.json for make_bottleneck_plots.py (defaults: ../data/rerun-2026-11-19/raw and .../summary.json)
import glob
import json
import os
import re
import statistics

here = os.path.dirname(os.path.abspath(__file__))
RAW = os.environ.get("RAW", os.path.join(here, "../data/rerun-2026-11-19/raw"))
SUMMARY = os.environ.get("SUMMARY", os.path.join(here, "../data/rerun-2026-11-19/summary.json"))


def read(path):
    with open(path, errors="ignore") as f:
        return f.read()


def run_label(path):
    # "$RAW/throughput/rustls-ring-D-r2.out" -> "rustls-ring-D-r2"
    return os.path.basename(path).replace(".out", "")


def window_rate(out_file):
    # the server's "window rx rate: X Gbps" line from run_server.sh
    m = re.search(r"window rx rate: ([\d.]+) Gbps", read(out_file))
    return float(m.group(1)) if m else None


# throughput: one entry per run, keyed "<provider>|<A or D>"
throughput = {}
for out_file in sorted(glob.glob(f"{RAW}/throughput/*.out")):
    label = run_label(out_file)
    m = re.match(r"(.+)-([AD])-r\d+$", label)
    rate = window_rate(out_file)
    if not m or rate is None:
        continue
    client = read(f"{RAW}/throughput/{label}/client.log")
    failed = sum(int(x) for x in re.findall(r"(?:sealed|opened)=\d+ failed=(\d+)", client))
    throughput.setdefault(f"{m.group(1)}|{m.group(2)}", []).append({"gbps": rate, "offload_failed": failed})

# latency: median and p99 per run, keyed "<config>|<payload bytes>"
latency = {}
for f in sorted(glob.glob(f"{RAW}/latency/*.client.log")):
    m = re.match(r"(\w)-(\d+)B-r\d+\.client\.log", os.path.basename(f))
    lat = re.search(r"LATENCY_US n=\d+ p50=([\d.]+) p99=([\d.]+)", read(f))
    if m and lat:
        latency.setdefault(f"{m.group(1)}|{m.group(2)}", []).append({"p50": float(lat.group(1)), "p99": float(lat.group(2))})

# endpoint timing stats: average over the steady-state 1 s intervals of each run
# (an interval counts as steady if its iteration count is at least 70% of the run's 90th percentile)
endpoint_stats = {}
for cfg in ["A", "D"]:
    for side in ["server", "client"]:
        for f in sorted(glob.glob(f"{RAW}/stats/stats-{cfg}-r*/{side}.log")):
            rows = re.findall(r"endpoint stats: iters=(\d+) busy=([\d.]+)% \(receive ([\d.]+)%, "
                              r"transmit\+rest ([\d.]+)%\) (\d+)ns/iter", read(f))
            rows = [[float(x) for x in row] for row in rows]
            if len(rows) < 4:
                continue
            iters = sorted(row[0] for row in rows)
            threshold = 0.7 * iters[int(0.9 * (len(iters) - 1))]
            steady = [row for row in rows if row[0] >= threshold]
            endpoint_stats.setdefault(f"{cfg}|{side}", []).append({
                "intervals": len(steady),
                "busy": statistics.mean(row[1] for row in steady),
                "receive": statistics.mean(row[2] for row in steady),
                "transmit_rest": statistics.mean(row[3] for row in steady),
                "ns_per_wakeup": statistics.mean(row[4] for row in steady),
            })

# crypto timing stats of run D: the client's TX sealer and the server's RX opener, plus their workers
# (the last cumulative line of each, once it covers at least 100000 batches/jobs)
crypto_stats = {}
for run in sorted(glob.glob(f"{RAW}/stats/stats-D-r*")):
    for side, kind in [("client", "tx"), ("server", "rx")]:
        if not os.path.exists(f"{run}/{side}.log"):
            continue
        text = read(f"{run}/{side}.log")
        batches = re.findall(rf"crypto-offload {kind} stats: batches=(\d+) segs/batch=([\d.]+) own=(\d+)ns/batch "
                             rf"wait=(\d+)ns/batch \(max (\d+)ns\) crypto-section=([\d.]+)% of task wall", text)
        workers = re.findall(rf"crypto-offload {kind.upper()} worker stats: jobs=(\d+) busy=([\d.]+)% of wall "
                             rf"\((\d+)ns/job\)", text)
        batches = [b for b in batches if int(b[0]) >= 100000]
        workers = [w for w in workers if int(w[0]) >= 100000]
        if not batches or not workers:
            continue
        b, w = batches[-1], workers[-1]
        crypto_stats.setdefault(kind, []).append({
            "batches": int(b[0]),
            "segs_per_batch": float(b[1]),
            "own_ns_per_batch": float(b[2]),
            "wait_ns_per_batch": float(b[3]),
            "max_wait_ns": float(b[4]),
            "section_pct_of_wall": float(b[5]),
            "worker_busy_pct": float(w[1]),
            "worker_ns_per_job": float(w[2]),
        })


# sizes like "2.19MB" in the client's --stats table, in bytes
def size(text):
    m = re.match(r"([\d.]+)\s*([A-Za-z]+)", text)
    units = {"B": 1, "kB": 1e3, "KB": 1e3, "MB": 1e6, "GB": 1e9}
    return float(m.group(1)) * units[m.group(2)] if m else float("nan")


# UDP RcvbufErrors during a run, from the snmp.before / snmp.after snapshots
def rcvbuf_errors(run_dir):
    def count(path):
        lines = read(path).split("\n")
        for header, values in zip(lines[::2], lines[1::2]):
            if header.startswith("Udp:") and "InDatagrams" in header:
                return dict(zip(header.split()[1:], values.split()[1:])).get("RcvbufErrors", 0)
        return 0
    return int(count(f"{run_dir}/snmp.after")) - int(count(f"{run_dir}/snmp.before"))


# window test: rate, median cwnd/inflight, loss and receive-buffer errors per run, keyed "win150" / "win2000"
window = {}
for out_file in sorted(glob.glob(f"{RAW}/window/*.out")):
    label = run_label(out_file)
    m = re.match(r"(win\d+)-r\d+$", label)
    rate = window_rate(out_file)
    if not m or rate is None:
        continue
    # client --stats rows: rate, rx rate, max cwnd, max inflight, lost packets, ...
    rows = []
    for line in read(f"{RAW}/window/{label}/client.log").split("\n"):
        cols = line.split("\t")
        if len(cols) >= 5 and cols[0].endswith("Gbps") and "Rate" not in cols[0]:
            rows.append((size(cols[2]), size(cols[3]), float(cols[4])))
    if len(rows) > 8:
        rows = rows[3:-3]   # skip slow start and the tail
    window.setdefault(m.group(1), []).append({
        "gbps": rate,
        "max_cwnd_mb": statistics.median(r[0] for r in rows) / 1e6,
        "max_inflight_mb": statistics.median(r[1] for r in rows) / 1e6,
        "lost_per_interval": statistics.mean(r[2] for r in rows),
        "rcvbuf_errors": rcvbuf_errors(f"{RAW}/window/{label}"),
    })


# The names inside a mangled Rust symbol, in order. Rust (v0) symbols write each name as its length
# followed by the name, e.g. "18s2n_quic_transport8endpoint8Endpoint"; crate hashes and back-references
# (like "Cs3D5yTJB1687_") are skipped. Rough, but enough to tell which module a function is in.
def rust_names(symbol):
    skip = re.compile(r"(?:C[sc][0-9A-Za-z]*_|B[0-9A-Za-z]*_|[MXY]s[0-9A-Za-z]*_)")
    names = []
    i = 0
    while i < len(symbol):
        m = skip.match(symbol, i)
        if m:
            i = m.end()
            continue
        m = re.compile(r"\d+").match(symbol, i)
        if m:
            n = int(m.group())
            name = symbol[m.end():m.end() + n]
            if 0 < n < 60 and len(name) == n and re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*", name):
                names.append(name)
                i = m.end() + n
                continue
        i += 1
    return [name for name in names if name not in ("std", "core", "alloc")]


# the functions to report per side: (label, the names its symbol starts with)
T = "s2n_quic_transport"
PROFILE_ITEMS = {
    "server": [
        ("transport::endpoint", [T, "endpoint", "Endpoint"]),
        ("connection_impl::ConnectionImpl", [T, "connection", "connection_impl", "ConnectionImpl"]),
        ("space::application::ApplicationSpace", [T, "space", "application", "ApplicationSpace"]),
        ("stream manager", [T, "stream", "manager", "AbstractStreamManager"]),
        ("ReceiveStream::on_data", [T, "stream", "receive_stream", "ReceiveStream", "on_data"]),
        ("memcpy", ["__memcpy_avx_unaligned_erms"]),
        ("event_loop::select (rx.ready poll)", ["s2n_quic_core", "io", "event_loop", "select", "Select"]),
        ("tokio park (time driver)", ["tokio", "runtime", "time", "Driver", "park_internal"]),
    ],
    "client": [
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
    ],
}

# profile of D: inclusive and self time of each item (its largest matching symbol), and time per thread
profile = {}
for side, items in PROFILE_ITEMS.items():
    symbols = []   # (inclusive %, self %, names)
    for line in read(f"{RAW}/profile/fp-D/{side}-endpoint-inclusive.txt").split("\n"):
        m = re.match(r"\s*([\d.]+)%\s+([\d.]+)%\s+\[\.\]\s+(\S+)", line)
        if m:
            symbol = m.group(3)
            names = rust_names(symbol) if symbol.startswith("_R") else [symbol]
            symbols.append((float(m.group(1)), float(m.group(2)), names))
    rows = []
    for label, prefix in items:
        hits = [s for s in symbols if s[2][:len(prefix)] == prefix]
        if hits:
            best = max(hits, key=lambda s: s[0])
            rows.append({"label": label, "inclusive": best[0], "self": best[1]})
    threads = {}
    for line in read(f"{RAW}/profile/fp-D/{side}-by-thread.txt").split("\n"):
        m = re.match(r"\s*([\d.]+)%\s+(\S+)", line)
        if m:
            threads[m.group(2)] = float(m.group(1))
    profile[side] = {"items": rows, "share_by_thread": threads}

# write the summary and say how many runs each part found
summary = {
    "throughput": throughput,
    "latency": latency,
    "endpoint_stats": endpoint_stats,
    "crypto_stats": crypto_stats,
    "window": window,
    "profile": profile,
}
os.makedirs(os.path.dirname(os.path.abspath(SUMMARY)), exist_ok=True)
with open(SUMMARY, "w") as f:
    json.dump(summary, f, indent=1, sort_keys=True)
print("wrote", SUMMARY)
for part in ["throughput", "latency", "endpoint_stats", "crypto_stats", "window"]:
    print(f"  {part}: " + ", ".join(f"{key} x{len(runs)}" for key, runs in sorted(summary[part].items())))
