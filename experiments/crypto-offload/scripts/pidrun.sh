#!/bin/bash
# usage: pidrun.sh label threads crypto port   (EXTRA_ENV passed through)
D=${LOOPBACK_DIR:-/mydata/qns-prof/offload-loopback}
( sleep 5; pidstat -t -p $(pgrep -d, s2n-quic-qns) 3 1 > $D/$1-pidstat.txt ) &
$(dirname "$0")/matrix.sh $1 $2 $3 $4 10000000000
wait
grep "^Average" $D/$1-pidstat.txt | awk 'NR==1 || $8+0 > 5 {print $4, $5, $6, $7, $8, $10, $11}' | column -t
