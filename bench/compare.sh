#!/usr/bin/env bash
# Benchmark fpt against comparator tools. Raw hyperfine output and JSON land in
# bench/results/. This script never installs anything; missing tools are skipped.
#
# Races (see the plan for the full acceptance matrix):
#   R1  fuzzy path filtering over a 1M-line candidate list
#   R3  full-tree listing (warm cache)
#   R4  content search reference numbers
#
# Environment knobs:
#   RUNS=10              hyperfine min runs per command
#   QUERIES="..."        space-separated queries for R1
#   CONTENT_QUERIES="..."  space-separated patterns for R4
set -euo pipefail

cd "$(dirname "$0")/.."

CORPUS=bench/corpus
PATHS="$CORPUS/paths-1m.txt"
KERNEL="$CORPUS/linux"
OUT=bench/results
STAMP=$(date -u +%Y%m%dT%H%M%SZ)
RUNS=${RUNS:-10}
RACES=${RACES:-"r1 r3 r1t r4"}
want() {
    case " $RACES " in
        *" $1 "*) return 0 ;;
        *) return 1 ;;
    esac
}
FF=${FF:-./target/release/fpt}
case "$FF" in
    /*) ;;
    *) FF="$PWD/$FF" ;;
esac
LOG="$OUT/$STAMP.txt"
mkdir -p "$OUT"

have() { command -v "$1" >/dev/null 2>&1; }

# Probe whether $FF is functional yet (the current scaffold stub is not).
ff_ready() {
    [ -x "$FF" ] || return 1
    "$FF" --filter __ff_probe__ < /dev/null > /dev/null 2>&1
}

ff_grep_ready() {
    [ -x "$FF" ] || return 1
    "$FF" --grep __ff_probe__ < /dev/null > /dev/null 2>&1
}

note() { echo "$@" | tee -a "$LOG"; }

run() {
    local name=$1
    local file="$OUT/$STAMP-${name//\//-}.json"
    shift
    note ""
    note "===== $name ====="
    hyperfine --warmup 2 --min-runs "$RUNS" --shell=default \
        --export-json "$file" "$@" | tee -a "$LOG"
}

# Slow races (single-tree walk, whole-pipeline) get fewer samples.
run_tree() {
    local name=$1
    local file="$OUT/$STAMP-${name//\//-}.json"
    shift
    note ""
    note "===== $name ====="
    hyperfine --warmup 1 --min-runs "${RUNS_TREE:-3}" --shell=default \
        --export-json "$file" "$@" | tee -a "$LOG"
}

note "fpt benchmark run $STAMP"
note "machine: $(uname -srm), $(nproc) vCPU, warm cache"
note "corpus: kernel=$(cat "$CORPUS/linux.commit" 2>/dev/null || echo n/a) paths=$(wc -l < "$PATHS" 2>/dev/null || echo n/a)"
for t in rg fzf fd hyperfine; do
    if have "$t"; then
        note "tool: $t $("$t" --version 2>/dev/null | head -1)"
    else
        note "tool: $t MISSING (skipped)"
    fi
done
if ff_ready; then
    note "tool: fpt $("$FF" --version)"
else
    note "tool: fpt not functional yet (skipped)"
fi

# --------------------------------------------------------------- R1: filter
if want r1 && [ -f "$PATHS" ]; then
    for q in ${QUERIES:-"ini" "src/main" "kernel"}; do
        if have fzf; then
            run "R1-fzf-$q" "fzf --filter '$q' < $PATHS"
        fi
        if ff_ready; then
            run "R1-fpt-$q" "$FF --filter '$q' < $PATHS"
        fi
    done
fi

# ----------------------------------------------------------------- R3: walk
if want r3 && [ -d "$KERNEL" ]; then
    if have rg; then
        run "R3-rg-files" "rg --files $KERNEL > /dev/null"
    fi
    if have fd; then
        run "R3-fd" "fd --type f . $KERNEL > /dev/null"
    fi
    run "R3-find" "find $KERNEL -type f -not -path '*/.git/*' > /dev/null"
    if ff_ready; then
        run "R3-fpt-list" "$FF --list $KERNEL > /dev/null"
    fi
fi

# ------------------------------------------------- R1T: indexed 1M-file tree
TREE="$CORPUS/tree-1m"
if want r1t && [ -d "$TREE" ] && ff_ready; then
    note ""
    if [ -f "$TREE/.index-built" ]; then
        note "index for $TREE already built (delete $TREE/.index-built to force)"
    else
        note "indexing $TREE (one-time)"
        "$FF" --index "$TREE" | tee -a "$LOG"
        touch "$TREE/.index-built"
    fi
    for q in ${QUERIES:-"ini" "src/main" "kernel"}; do
        run_tree "R1T-fpt-$q" "cd $TREE && $FF '$q' > /dev/null"
        run_tree "R1T-fpt-walk-$q" "cd $TREE && $FF --no-index '$q' > /dev/null"
        if have rg && have fzf; then
            run_tree "R1T-pipe-$q" "rg --files $TREE | fzf --filter '$q' > /dev/null"
        fi
    done
fi

# -------------------------------------------------------------- R4: content
if want r4 && [ -d "$KERNEL" ] && have rg; then
    if ff_grep_ready; then
        if [ -f "$CORPUS/indexed-linux" ]; then
            note "content index for $KERNEL already built"
        else
            note "indexing $KERNEL (paths + content, one-time)"
            "$FF" --index "$KERNEL" | tee -a "$LOG"
            touch "$CORPUS/indexed-linux"
        fi
    fi
    for q in ${CONTENT_QUERIES:-"get_random_u32"}; do
        run "R4-rg-$q" "rg --no-messages -S -n '$q' $KERNEL > /dev/null || true"
        if ff_grep_ready; then
            run "R4-fpt-$q" "cd $KERNEL && $FF --grep '$q' > /dev/null"
        fi
    done
fi

note ""
note "done: $STAMP"
