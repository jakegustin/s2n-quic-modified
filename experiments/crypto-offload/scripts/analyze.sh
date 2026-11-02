#!/bin/bash
# Usage: analyze.sh <capture-dir>   (dir contains perf.data from run_server.sh / run_client.sh)
D=${1:?capture dir}
echo "=== Time by bucket (self time, regex-classified; approximate) ==="
perf report -i "$D/perf.data" --no-children --sort sym --stdio -g none -F overhead,sym 2>/dev/null \
 | grep -v '^#' | grep -v '^$' | awk '
{pct=$1; sub("%","",pct); line=$0;
 if (line ~ /\[k\]/) {
   if (line ~ /copy_user|copy_from_iter|copy_to_iter|skb_datagram|check_object|_copy|csum|udp_send_skb|ip_|udp_|sock_alloc_send|skb_|__dev_queue|dev_hard|ixgbe|i40e|mlx|net_tx|net_rx|sendmsg|recvmsg|sys_/) k="kernel: network/IO";
   else k="kernel: other" }
 else if (line ~ /aes|gcm|ghash|aead|CRYPTO|gmult|clmul|protect|chacha|poly1305/) k="crypto (AEAD + header protection)";
 else if (line ~ /memcpy|memmove|memset|malloc|free|alloc/) k="memcpy/alloc";
 else if (line ~ /s2n_quic|s2n_codec/) k="QUIC protocol logic";
 else k="other user";
 s[k]+=pct} END{for(k in s) printf "%6.1f%%  %s\n", s[k], k}' | sort -rn
echo
echo "=== Top 25 symbols (truncated) ==="
perf report -i "$D/perf.data" --no-children --sort dso,sym --stdio -g none 2>/dev/null | grep -v '^#' | grep -v '^$' | head -25 | cut -c1-140
echo
echo "=== Top 12 kernel symbols ==="
perf report -i "$D/perf.data" --no-children --sort sym --stdio -g none 2>/dev/null | grep '\[k\]' | head -12 | cut -c1-100
echo
[ -f "$D/perfstat.txt" ] && { echo "=== perf stat ==="; grep -E 'cycles|instructions|context|migrations|elapsed' "$D/perfstat.txt"; }
[ -f "$D/mpstat.txt" ] && { echo; echo "=== Busiest CPUs (mpstat average) ==="; grep Average "$D/mpstat.txt" | awk 'NR>2 && $2!="all"{print 100-$NF, $0}' | sort -rn | head -3 | cut -d' ' -f2-; }
