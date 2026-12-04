default:
    @just --list

setup:
    cargo fetch --locked

fmt:
    cargo fmt --package agent-parser

fmt-check:
    cargo fmt --package agent-parser -- --check

lint:
    cargo clippy --all-targets --locked -- -D warnings

test:
    cargo test --all-targets --locked
    cargo test --doc --locked

# This repository contains one library; README is a compiled documentation input.
test-affected base="origin/main":
    #!/usr/bin/env bash
    set -euo pipefail
    base=$(git merge-base {{ quote(base) }} HEAD)
    files=$(git diff --name-only "$base" --; git ls-files --others --exclude-standard)
    affected=false
    while IFS= read -r file; do
        case "$file" in
            ""|docs/*|LICENSE) ;;
            *) affected=true ;;
        esac
    done <<< "$files"
    if "$affected"; then
        echo 'Selected agent-parser: source, tests, compiled README, or package configuration changed.'
        just test
    else
        echo 'No test inputs changed.'
    fi

coverage:
    cargo llvm-cov --all-targets --locked --ignore-filename-regex '(^|/)(tests|scripts)/' --fail-under-lines 90 --fail-under-functions 90

typecheck:
    bun x --package typescript@7.0.2 tsc --noEmit docs/harness-logs/*.ts

check: fmt-check lint test coverage typecheck

build:
    cargo build --all-targets --locked

docs:
    cargo doc --no-deps --locked

# Remove ignored, reinstallable outputs and expired scratch files
clean:
    #!/bin/sh
    set -eu
    git config --no-includes --file .cleanup --list >/dev/null
    targets=$(git config --no-includes --file .cleanup --get-all clean.path) || test "$?" -eq 1
    printf '%s\n' "$targets" | while IFS= read -r target; do
        case "$target" in
            '') continue ;;
            /*|../*|*/../*|*/..|..|.|./*|*/./*) exit 1 ;;
            */) [ -d "$target" ] && [ ! -L "${target%/}" ] || continue ;;
            *) [ -f "$target" ] && [ ! -L "$target" ] || continue ;;
        esac
        git --literal-pathspecs clean -fdX -- "$target"
    done
    if [ -d .tmp ] && [ ! -L .tmp ] && git check-ignore -q -- .tmp/; then
        find .tmp -xdev -mindepth 1 -maxdepth 1 -type f -mtime +0 -ctime +0 \
            -exec git --literal-pathspecs clean -fX -- {} +
    fi
