#!/bin/bash

# how to use: irq_pin.sh pin|undo|show [--local]
#   pin: save the IRQ affinities to ~/irq_affinity_before.txt, stop irqbalance, move the NIC IRQs
#        off the benchmark cores. undo: restore them. show: print them.
#   Run on node 0; it then runs itself on node 1 with --local. Runtime only (a reboot undoes it).
source "$(dirname "$0")/lib.sh"

saved=~/irq_affinity_before.txt
irqs=$(ls /sys/class/net/$IF/device/msi_irqs | sort -n)
host=$(hostname -s)

# save the current affinities, then spread the NIC IRQs round-robin over IRQ_SAFE_CPUS
pin() {
  if [ ! -s $saved ]; then
    for irq in $irqs; do
      echo "$irq $(cat /proc/irq/$irq/smp_affinity_list)"
    done > $saved
  fi
  sudo systemctl stop irqbalance

  local cpus=($IRQ_SAFE_CPUS)
  local n=0
  for irq in $irqs; do
    echo ${cpus[$((n % ${#cpus[@]}))]} | sudo tee /proc/irq/$irq/smp_affinity_list > /dev/null
    n=$((n + 1))
  done
  echo "$host: pinned $n IRQs of $IF to CPUs $IRQ_SAFE_CPUS"
}

# put the saved affinities back and restart irqbalance
undo() {
  if [ ! -s $saved ]; then
    die "$host: nothing saved in $saved"
  fi
  while read irq cpus; do
    echo $cpus | sudo tee /proc/irq/$irq/smp_affinity_list > /dev/null
  done < $saved
  rm $saved
  sudo systemctl start irqbalance
  echo "$host: restored"
}

# print every NIC IRQ with the CPUs it may run on
show() {
  echo "$host: irqbalance $(systemctl is-active irqbalance); IRQ:cpus"
  for irq in $irqs; do
    printf "%s:%s " $irq $(cat /proc/irq/$irq/smp_affinity_list)
  done
  echo
}

# do it here, then on node 1
case $1 in
  pin)  pin ;;
  undo) undo ;;
  show) show ;;
  *)    die "usage: irq_pin.sh pin|undo|show [--local]" ;;
esac
if [ "$2" != --local ]; then
  sync_scripts
  on_node1 $NODE1_SCRIPTS/irq_pin.sh $1 --local
fi
