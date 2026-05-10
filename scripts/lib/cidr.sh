#!/usr/bin/env bash
# scripts/lib/cidr.sh — sourced by install.sh and tests
#
# validate_cidr <string>
#   Returns 0 if the string is a syntactically valid IPv4 CIDR.
#   Returns 1 otherwise.
#
#   Valid: octets 0-255 with no leading zeros (except "0"),
#          prefix 0-32 with no leading zeros (except "0").
#   Does not validate routability or network sanity (0.0.0.0/0 passes).

validate_cidr() {
  local cidr=${1-}
  local ip prefix
  case "$cidr" in
    */*) ip=${cidr%/*}; prefix=${cidr#*/} ;;
    *) return 1 ;;
  esac

  # Prefix: 0..32, no leading zeros except "0" itself.
  case "$prefix" in
    0|[1-9]|[12][0-9]|3[0-2]) ;;
    *) return 1 ;;
  esac

  # IP: four dot-separated octets, no leading zeros, each 0..255.
  local IFS=.
  # shellcheck disable=SC2206
  local octets=( $ip )
  [[ ${#octets[@]} -eq 4 ]] || return 1

  local octet
  for octet in "${octets[@]}"; do
    case "$octet" in
      0|[1-9]|[1-9][0-9]|1[0-9][0-9]|2[0-4][0-9]|25[0-5]) ;;
      *) return 1 ;;
    esac
  done
  return 0
}
