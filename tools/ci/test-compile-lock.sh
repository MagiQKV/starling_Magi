#!/usr/bin/env bash
# Serialize the two large test compiles, preserving the configured compiler cache wrapper.
set -euo pipefail
# Cargo retries E2BIG with newline-delimited response files; inspect without rewriting argv.
classify_args=()
for arg in "$@"; do
  if [[ "$arg" == @* && -f "${arg#@}" ]]; then
    while IFS= read -r line || [ -n "$line" ]; do
      classify_args+=("$line")
    done < "${arg#@}"
  else
    classify_args+=("$arg")
  fi
done
crate_name= previous= test_unit=false
for arg in "${classify_args[@]}"; do
  if [ "$previous" = --crate-name ]; then crate_name=$arg; fi
  case "$arg" in
    --crate-name=*) crate_name=${arg#--crate-name=} ;;
    --test) test_unit=true ;;
  esac
  previous=$arg
done
command=("$@")
if [ -n "${SUNRISE_TEST_RUSTC_WRAPPER:-}" ]; then
  command=("$SUNRISE_TEST_RUSTC_WRAPPER" "$@")
fi
heavy=false
case "$crate_name" in
  sunrise_mod_dimension_game|sunrise_hot_paths_game|sunrise_game|sunrise_official) heavy=true ;;
  sunrise_client|sunrise_client_lib|sunrise_client_gameplay|sunrise_gameplay|sunrise_gameplay_common|sunrise_client_render)
    if $test_unit; then heavy=true; fi ;;
esac
lock_file="${RUNNER_TEMP:?}/sunrise-lib-test-compile.lock"
if $heavy; then
  # Keep the lock in flock's parent, not in compiler/cache daemon descendants.
  exec flock -x -o "$lock_file" "${command[@]}"
fi
if [ "${SUNRISE_TEST_LOCK_SHARED_OTHERS:-}" = 1 ]; then
  # On 16 GiB hosted runners, small compiles share the lock so heavy units run alone.
  exec flock -s -o "$lock_file" "${command[@]}"
fi
exec "${command[@]}"
