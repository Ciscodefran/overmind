#!/usr/bin/env bash
# Table-driven tests for validate_cidr (scripts/lib/cidr.sh)
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
# shellcheck disable=SC1091
source "${SCRIPT_DIR}/../scripts/lib/cidr.sh"

pass=0
fail=0
expect() {
  local desc=$1 expected=$2 input=$3
  local result=0
  if validate_cidr "$input"; then result=0; else result=1; fi
  if [[ $result -eq $expected ]]; then
    printf 'PASS  %-32s (%s)\n' "$desc" "$input"
    pass=$((pass + 1))
  else
    printf 'FAIL  %-32s (%s) got=%d expected=%d\n' "$desc" "$input" "$result" "$expected"
    fail=$((fail + 1))
  fi
}

# Valid IPv4 CIDRs (expect 0 = pass)
expect "default tailnet"      0 "100.64.0.0/10"
expect "private /8"           0 "10.0.0.0/8"
expect "private /16"          0 "192.168.1.0/24"
expect "loopback /8"          0 "127.0.0.0/8"
expect "max prefix /32"       0 "10.0.0.0/32"
expect "min prefix /0"        0 "0.0.0.0/0"
expect "all-ones"             0 "255.255.255.255/32"

# Invalid (expect 1 = reject)
expect "missing prefix"       1 "10.0.0.0"
expect "empty"                1 ""
expect "octet 256"            1 "256.0.0.1/8"
expect "octet 999"            1 "999.0.0.1/8"
expect "prefix 33"            1 "10.0.0.0/33"
expect "prefix negative"      1 "10.0.0.0/-1"
expect "non-numeric octet"    1 "10.0.0.a/8"
expect "leading dot"          1 ".10.0.0.0/8"
expect "trailing slash"       1 "10.0.0.0/"
expect "leading slash only"   1 "/10"
expect "non-numeric prefix"   1 "10.0.0.0/abc"
expect "ipv6 not supported"   1 "::1/128"
expect "extra octet"          1 "10.0.0.0.0/8"
expect "missing octet"        1 "10.0.0/8"

printf '\n%d passed, %d failed\n' "$pass" "$fail"
[[ $fail -eq 0 ]]
