#!/usr/bin/env bash
# The codec gate: audio codecs are described by ONE table, `devcaps::AUDIO_FORMATS`
# (rust-modules/platform/src/devcaps.rs), and everything else asks it (`audio_format`,
# `audio_kind`, `audio_load`, the per-surface name lookups, ...). Non-test code outside that file
# therefore never uses a codec NAME as a branch condition. A name used to decide something is a
# per-codec special case that the table's next column should own, and the compiler cannot see it.
#
# What fails, outside rust-modules/platform/src/devcaps.rs and outside test code:
#   == "<codec>"   != "<codec>"   == b"<codec>"   eq_ignore_ascii_case("<codec>")
#                                        a comparison against a codec name, either side
#   "<codec>" =>   "<codec>" |           a match arm (or matches! alternative) on one
#   starts_with("pcm   contains("dts   contains("atmos        a substring test for a codec family
#   == "DTS"  == "PCM"  == "AC3 PLUS"  == "AC3"  == "AAC"  == "OPUS"     the Load names, compared
#                                        the same ways or matched as an arm
# <codec> is one of: aac ac3 eac3 ec-3 dts dca truehd mlp opus flac alac vorbis mp3 pcm_*.
# Log lines, error text and comments that merely mention a codec do not match: only a comparison
# or an arm does.
#
# Test code is skipped: `*_tests.rs`, `*_test_support.rs`, `tests.rs`, anything under a `tests/`
# directory, and each inline `#[cfg(test)] mod name { ... }` block (a `#[cfg(test)]` on a single item,
# `mod name;` included, skips nothing; production code after a test module is scanned).
#
# One allowlist, `ci/allow/codecs.txt` (`# count: N`, audited by tests/test_harness.py):
# `path<TAB>reason`, matched by path alone. It holds only what is a wire spelling rather than a
# playback decision. A stale entry (a path with no hit left) fails. There is no migration list.
#
# Usage: ci/check-codecs.sh [DIR...]   (default: every crate's src/ under rust-modules/; the
# harness plants violations under a temporary DIR to prove the gate catches each pattern)
set -uo pipefail
cd "$(dirname "$0")/.."
fails=0
fail() { echo "::error::check-codecs: $*"; fails=$((fails+1)); }
ok()   { echo "  ok — $*"; }

TABLE=rust-modules/platform/src/devcaps.rs
ALLOW=ci/allow/codecs.txt
if [ "$#" -gt 0 ]; then
  roots=("$@"); selftest=1
else
  roots=(rust-modules/src rust-modules/*/src); selftest=0
fi
for r in "${roots[@]}"; do
  [ -d "$r" ] || fail "scanned path missing: $r — the codec gate would silently scan nothing here"
done
[ "$selftest" -eq 1 ] || [ -f "$TABLE" ] || fail "the format table's file is missing: $TABLE"

C='aac|ac3|eac3|ec-3|dts|dca|truehd|mlp|opus|flac|alac|vorbis|mp3|pcm_[a-z0-9_]*'
L='DTS|PCM|AC3 PLUS|AC3|AAC|OPUS'
RE="((==|!=)[[:space:]]*b?|eq_ignore_ascii_case\\(b?)\"($C|$L)\"|\"($C|$L)\"([[:space:]]*(=>|\\||==|!=)|\\.eq_ignore_ascii_case)|starts_with\\(\"pcm|contains\\(\"dts|contains\\(\"atmos"

# A file's production code with its test modules blanked (line numbers kept): from a `#[cfg(test)]`
# (with any further attributes) followed by an inline `mod name` item, through the `}` that closes
# it at the `mod` line's own indentation. Production code after a test module is still scanned.
production() {
  awk 'function blank() { print "" }
       { l[NR] = $0 }
       END {
         i = 1
         while (i <= NR) {
           if (l[i] ~ /^[ \t]*#\[cfg\(test\)\][ \t]*$/) {
             j = i + 1
             while (j <= NR && l[j] ~ /^[ \t]*#\[/) j++
             if (j <= NR && l[j] ~ /^[ \t]*(pub(\([a-z]+\))? )?mod [A-Za-z0-9_]+[ \t]*(\{.*)?$/ && l[j] !~ /\}[ \t]*$/) {
               match(l[j], /^[ \t]*/); indent = substr(l[j], 1, RLENGTH)
               k = j + 1
               while (k <= NR && l[k] != indent "}") k++
               for (; i <= k && i <= NR; i++) blank()
               continue
             }
           }
           print l[i]; i++
         }
       }' "$1"
}

# hits: `path:line:text` for every codec-name branch in non-test code.
hits() {
  find "${roots[@]}" -name '*.rs' -not -path '*/tests/*' -not -name '*_tests.rs' -not -name '*_test_support.rs' \
      -not -name 'tests.rs' | sort | while read -r f; do
    [ "$f" = "$TABLE" ] && continue
    production "$f" | sed -E 's|//.*$||' | grep -nE "$RE" | sed "s|^|$f:|"
  done
}

echo "== check-codecs =="
all=$(hits)   # once: under pipefail a piped grep -q fails on the early close
bad=0; n_allowed=0
while IFS= read -r line; do
  [ -z "$line" ] && continue
  path="${line%%:*}"
  if [ "$selftest" -eq 0 ] && grep -qE "^${path}	" "$ALLOW"; then n_allowed=$((n_allowed+1))
  else echo "    $line"; bad=$((bad+1)); fi
done <<<"$all"
if [ "$bad" -eq 0 ]; then ok "no codec name decides anything outside the format table ($n_allowed allowlisted hit(s))"
else fail "codecs: $bad branch(es) on a codec name outside $TABLE — add the fact as a column of AUDIO_FORMATS and read it"; fi

if [ "$selftest" -eq 0 ]; then
  stale=0
  while IFS=$'\t' read -r path rest; do
    [ -z "$path" ] && continue
    [ -f "$path" ] || { echo "    stale: $path (no such file)"; stale=$((stale+1)); continue; }
    grep -q "^${path}:" <<<"$all" || { echo "    stale: $path (no codec branch left)"; stale=$((stale+1)); }
  done < <(grep -v '^#' "$ALLOW")
  if [ "$stale" -eq 0 ]; then ok "no stale allowlist entry"; else fail "$stale stale allowlist entr(ies) — delete them with the branch"; fi
fi

if [ "$fails" -eq 0 ]; then echo "check-codecs: all gates green"; else echo "check-codecs: $fails gate(s) red"; exit 1; fi
