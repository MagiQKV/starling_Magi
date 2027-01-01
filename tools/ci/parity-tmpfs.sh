#!/usr/bin/env bash

# Backs this checkout's .local with tmpfs scratch while the prepared data and build caches stay on disk.
set -euo pipefail

base=${PARITY_TMPFS_BASE:-/dev/shm/sunrise-parity}
min_gib=${PARITY_TMPFS_MIN_GIB:-4}
min_mem_gib=${PARITY_TMPFS_MIN_MEM_GIB:-8}
skip_mount_check=${PARITY_TMPFS_SKIP_MOUNT_CHECK:-0}
disk=.local-disk

usage() {
  echo "usage: parity-tmpfs.sh [on [--soft] | off | status | clean]" >&2
  exit 2
}

sha256() {
  if command -v sha256sum > /dev/null; then
    sha256sum
  elif command -v shasum > /dev/null; then
    shasum -a 256
  else
    python3 -c 'import hashlib, sys; print(hashlib.sha256(sys.stdin.buffer.read()).hexdigest() + "  -")'
  fi
}

key=$(printf '%s' "$PWD" | sha256 | cut -c1-12)
target="$base/$key"

linked() {
  [ -L .local ] && [ "$(readlink .local)" = "$target" ]
}

persistent_name() {
  case "$1" in
    parity-target | parity-runner | rea | logs | gate | witness | datafix | state_transcript | network-parity-witness | command-registries | tools | datagen | minecraft | sunrise-client | sunrise-client-*) return 0 ;;
  esac
  return 1
}

link_persistent() {
  local entry name
  for entry in "$disk"/* "$disk"/.[!.]*; do
    [ -e "$entry" ] || [ -L "$entry" ] || continue
    name=$(basename "$entry")
    if [ -L "$entry" ] || persistent_name "$name"; then
      ln -sfn "$PWD/$disk/$name" ".local/$name"
    fi
  done
}

fail_state() {
  echo "parity-tmpfs: $1" >&2
  exit 1
}

cmd_on() {
  local soft=0
  case "${1:-}" in
    "") ;;
    --soft) soft=1 ;;
    *) usage ;;
  esac
  [ "$#" -le 1 ] || usage

  if linked && [ -d "$target" ]; then
    [ -d "$disk" ] || fail_state ".local is linked to $target but $disk is missing"
    mkdir -p "$disk/parity-target" "$disk/parity-runner"
    link_persistent
    echo "parity-tmpfs: .local already tmpfs-backed at $target"
    return 0
  fi

  refuse() {
    echo "parity-tmpfs: cannot use tmpfs scratch: $1" >&2
    if [ "$soft" = 1 ]; then
      echo "parity-tmpfs: --soft: leaving .local on disk, untouched" >&2
      exit 0
    fi
    exit 1
  }

  local probe=$base fstype avail_kib mem_kib
  while [ ! -d "$probe" ] && [ "$probe" != / ] && [ "$probe" != . ]; do probe=$(dirname "$probe"); done
  if [ "$skip_mount_check" != 1 ]; then
    fstype=$(df -PT "$probe" 2> /dev/null | awk 'NR==2{print $2}' || true)
    case "$fstype" in
      tmpfs | ramfs) ;;
      "") refuse "cannot read the file system type of $probe (df -T unavailable); $base must be a tmpfs mount" ;;
      *) refuse "$base is on $fstype, not tmpfs" ;;
    esac
  fi
  avail_kib=$(df -Pk "$probe" 2> /dev/null | awk 'NR==2{print $4}' || true)
  if [ -z "$avail_kib" ] || ! awk -v a="$avail_kib" -v m="$min_gib" 'BEGIN { exit !(a >= m * 1048576) }'; then
    refuse "${avail_kib:-0} KiB free on $probe, need at least $min_gib GiB (PARITY_TMPFS_MIN_GIB)"
  fi
  if [ -r /proc/meminfo ]; then
    mem_kib=$(awk '/^MemAvailable:/{print $2}' /proc/meminfo)
    if [ -n "$mem_kib" ] && ! awk -v a="$mem_kib" -v m="$min_mem_gib" 'BEGIN { exit !(a >= m * 1048576) }'; then
      refuse "MemAvailable is $mem_kib KiB, need at least $min_mem_gib GiB so earlyoom is not tripped (PARITY_TMPFS_MIN_MEM_GIB)"
    fi
  fi
  mkdir -p "$target" 2> /dev/null || refuse "cannot create $target"

  if linked; then
    [ -d "$disk" ] || fail_state ".local is linked to $target but $disk is missing"
  else
    if [ -e .local ] || [ -L .local ]; then
      [ ! -e "$disk" ] && [ ! -L "$disk" ] || fail_state "both .local and $disk exist: run 'parity-tmpfs.sh off' or remove $disk first"
      mv .local "$disk"
    else
      [ ! -e "$disk" ] && [ ! -L "$disk" ] || fail_state ".local is missing but $disk exists: move it back or remove it first"
      mkdir "$disk"
    fi
    ln -s "$target" .local
  fi
  mkdir -p "$disk/parity-target" "$disk/parity-runner"
  link_persistent
  echo "parity-tmpfs: .local -> $target (persistent entries stay in $disk)"
}

cmd_off() {
  [ "$#" -eq 0 ] || usage
  if ! linked; then
    echo "parity-tmpfs: .local is not tmpfs-backed; nothing to do"
    return 0
  fi
  [ -d "$disk" ] || fail_state "$disk is missing; leaving .local linked to $target"
  rm .local
  rm -rf "${target:?}"
  mv "$disk" .local
  echo "parity-tmpfs: .local is back on disk"
}

cmd_status() {
  [ "$#" -eq 0 ] || usage
  if linked; then
    echo ".local: tmpfs-backed"
    echo "target: $target"
    if [ -d "$target" ]; then
      df -Pk "$target" | awk 'NR==2{printf "tmpfs: %d MiB free of %d MiB, %d MiB used\n", $4 / 1024, $2 / 1024, $3 / 1024}'
      echo "scratch: $(du -sk "$target" | cut -f1) KiB in $target"
    else
      echo "tmpfs: target is missing (cleared since it was made); run 'parity-tmpfs.sh on' again"
    fi
  elif [ -e .local ] || [ -L .local ]; then
    echo ".local: disk-backed"
    echo "target: $PWD/.local (tmpfs would use $target)"
    df -Pk .local | awk 'NR==2{printf "disk: %d MiB free, %d MiB used\n", $4 / 1024, $3 / 1024}'
  else
    echo ".local: absent"
    echo "target: tmpfs would use $target"
  fi
}

cmd_clean() {
  [ "$#" -eq 0 ] || usage
  if ! linked; then
    echo "parity-tmpfs: .local is not tmpfs-backed; nothing to clean"
    return 0
  fi
  [ -d "$target" ] || return 0
  local entry removed=0
  for entry in "$target"/* "$target"/.[!.]*; do
    [ -e "$entry" ] || [ -L "$entry" ] || continue
    [ -L "$entry" ] && continue
    rm -rf "${entry:?}"
    removed=$((removed + 1))
  done
  echo "parity-tmpfs: removed $removed scratch entries from $target"
}

command=${1:-on}
[ "$#" -eq 0 ] || shift
case "$command" in
  on) cmd_on "$@" ;;
  off) cmd_off "$@" ;;
  status) cmd_status "$@" ;;
  clean) cmd_clean "$@" ;;
  *) usage ;;
esac
