#!/bin/bash

# how to use: setup.sh     (on node 0; sets up BOTH nodes; safe to rerun, and rerun it after a reboot)
# env:   SKIP_BUILD=1 to skip the cargo builds
source "$(dirname "$0")/lib.sh"

repo=$(cd "$SCRIPTS_DIR/../../.." && pwd)

# node 1 must be reachable over ssh without a password
if ! ssh -o BatchMode=yes "$NODE1" true; then
  die "cannot ssh to $NODE1 without a password (set up a key, and accept the host key once)"
fi

# tools on both nodes (perf for this kernel, sysstat, rsync, iperf3, OpenSSL 1.1 headers, matplotlib)
echo "== installing packages on both nodes"
packages="linux-tools-common linux-tools-$(uname -r) sysstat rsync iperf3 libssl-dev python3-matplotlib"
on_both sudo apt-get update -qq
on_both sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -qq $packages > /dev/null

# /mydata on both nodes; node 1's working directory, which ~/offload points to
echo "== preparing $DATA and $NODE1_DIR"
on_both sudo chown $USER $DATA
on_node1 mkdir -p $NODE1_DIR
on_node1 ln -sfn $NODE1_DIR offload

# rust toolchain on /mydata (/ is small), also added to ~/.bashrc
export RUSTUP_HOME=$DATA/rustup CARGO_HOME=$DATA/cargo PATH=$DATA/cargo/bin:$PATH
if [ ! -x $CARGO_HOME/bin/cargo ]; then
  echo "== installing rust into $DATA"
  curl -sSf https://sh.rustup.rs | sh -s -- -y --no-modify-path --profile minimal
fi
if ! grep -q RUSTUP_HOME ~/.bashrc; then
  echo "export RUSTUP_HOME=$RUSTUP_HOME CARGO_HOME=$CARGO_HOME PATH=$CARGO_HOME/bin:\$PATH" >> ~/.bashrc
fi

# build the four qns variants (only recompiles what changed), then copy them to node 1
if [ "$SKIP_BUILD" != 1 ]; then
  echo "== building qns (about 10 minutes the first time; log in $DATA/build.log)"
  cd "$repo/quic"
  {
    CARGO_TARGET_DIR=$DATA/qns-target         cargo build --release -p s2n-quic-qns &&
    CARGO_TARGET_DIR=$DATA/qns-target-ring    cargo build --release -p s2n-quic-qns --features rustls-ring &&
    CARGO_TARGET_DIR=$DATA/qns-target-ossl111 cargo build --release -p s2n-quic-qns --features rustls-openssl &&
    CARGO_TARGET_DIR=$DATA/qns-target-fp CARGO_PROFILE_RELEASE_DEBUG=true RUSTFLAGS="-C force-frame-pointers=yes" \
      cargo build --release -p s2n-quic-qns
  } > $DATA/build.log 2>&1 || die "build failed, see $DATA/build.log"
  cd - > /dev/null
fi
echo "== copying the binaries to node 1"
for variant in default ring ossl111 fp; do
  rsync -a "$(server_bin $variant)" "$NODE1:$NODE1_DIR/$(client_bin $variant)"
done
sync_scripts

# runtime settings that a reboot resets: perf access with kernel symbols, readable tracefs, IRQ pinning
echo "== runtime settings"
on_both sudo sysctl -qw kernel.perf_event_paranoid=-1 kernel.kptr_restrict=0
on_both sudo mount -o remount,mode=755 /sys/kernel/tracing
"$SCRIPTS_DIR/irq_pin.sh" pin

# check the link: expect about 23-25 Gbps
echo "== link check (iperf3, 5 s)"
iperf3 -s -1 > /dev/null &
sleep 1
on_node1 iperf3 -c $SIP -t 5 | grep receiver
wait
echo "setup done"
