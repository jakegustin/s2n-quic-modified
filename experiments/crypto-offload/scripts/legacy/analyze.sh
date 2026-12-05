#!/bin/bash

# how to use: analyze.sh <capture dir>     (a directory from run_server.sh / run_client.sh)
source "$(dirname "$0")/../lib.sh"

dir=$1
data=$dir/perf.data
if [ ! -f "$data" ]; then
  die "usage: analyze.sh <capture dir>   (the directory must contain perf.data)"
fi

# self time per symbol, one line each ("12.40%  [.] name"; [k] marks kernel symbols)
symbols=$(perf report -i "$data" --sort sym --stdio -q -g none --no-children 2>/dev/null)

# self time summed into rough categories by symbol name (approximate); each category skips the
# symbols already counted by the ones above it
net="copy_user|copy_from_iter|copy_to_iter|skb_|_copy|csum|check_object|ip_|udp_|sock_alloc_send|dev_queue|dev_hard|mlx|ixgbe|i40e|net_tx|net_rx|sendmsg|recvmsg|sys_"
crypto="aes|gcm|ghash|aead|CRYPTO|gmult|clmul|protect|chacha|poly1305"
mem="memcpy|memmove|memset|malloc|free|alloc"
quic="s2n_quic|s2n_codec"
kernel=$(echo "$symbols" | grep '\[k\]')
user=$(echo "$symbols" | grep -v '\[k\]')

# add up the percentages (first column) of the lines it is given
sum() { awk '{ total += $1 } END { printf "%5.1f%%", total }'; }

echo "=== Time by category ==="
{
  echo "$(echo "$kernel" | grep -E "$net" | sum)  kernel: network/IO"
  echo "$(echo "$kernel" | grep -vE "$net" | sum)  kernel: other"
  echo "$(echo "$user" | grep -E "$crypto" | sum)  crypto (AEAD + header protection)"
  echo "$(echo "$user" | grep -vE "$crypto" | grep -E "$mem" | sum)  memcpy/alloc"
  echo "$(echo "$user" | grep -vE "$crypto|$mem" | grep -E "$quic" | sum)  QUIC protocol logic"
  echo "$(echo "$user" | grep -vE "$crypto|$mem|$quic" | sum)  other user"
} | sort -rn

# the hottest symbols overall, then the hottest kernel symbols
echo
echo "=== Top 25 symbols ==="
echo "$symbols" | head -25 | cut -c1-140
echo
echo "=== Top 12 kernel symbols ==="
echo "$symbols" | grep '\[k\]' | head -12 | cut -c1-100

# perf stat counters and the busiest CPUs, if the capture has them
if [ -f "$dir/perfstat.txt" ]; then
  echo
  echo "=== perf stat ==="
  grep -E 'cycles|instructions|context|migrations|elapsed' "$dir/perfstat.txt"
fi
if [ -f "$dir/mpstat.txt" ]; then
  echo
  echo "=== Busiest CPUs (mpstat average) ==="
  busy_cpus "$dir/mpstat.txt" 0 | sort -k2 -rn | head -3
fi
