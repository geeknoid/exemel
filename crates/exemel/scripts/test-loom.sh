#!/usr/bin/env bash
set -euo pipefail

RUSTFLAGS="${RUSTFLAGS:-} --cfg loom" cargo test -q -p exemel --lib --no-default-features --features xpath \
    ::loom_tests:: -- --format pretty --color never |
    awk '
        { print }
        /^test sync::loom_tests::.* \.\.\. ok$/ { sync_models++ }
        /^test xpath::materialization_budget::loom_tests::.* \.\.\. ok$/ { budget_models++ }
        END {
            if (sync_models < 6 || budget_models < 4) {
                print "Expected six synchronization and four XPath budget models to pass" > "/dev/stderr"
                exit 1
            }
        }
    '
