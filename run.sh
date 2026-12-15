#!/usr/bin/env bash
# Direct Cast: builds and runs it, in release unless told otherwise. Windows: run.ps1.
#
#   ./run.sh                     build, then open it
#   ./run.sh --debug --lang en   the debug build, in English
#   ./run.sh --test --jobs 1     the tests, one at a time
#
# Options, the same in every Joko Games project:
#   --release       the release build (the default)
#   --debug         the debug build: quicker to rebuild
#   --test run the tests and stop (debug build unless --release is given); the rest of the
#                   line goes to cargo test: ./run.sh --test some_name
#   --check         run the checks of the CI, format and clippy, and stop
#   --build         build and stop
#   --skip-build    use what is already built
#   --jobs N        build and test with N jobs at most, to spare the machine
#   --help          this text
#
# Anything else goes to the program.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"

release=true
profile_given=false
test=false
check=false
build_only=false
skip_build=false
jobs=
rest=()

die() { echo "error: $*" >&2; exit 1; }
say() { printf '\033[36m==> %s\033[0m\n' "$*"; }
number() { [[ "${2-}" =~ ^[1-9][0-9]*$ ]] || die "$1 needs a number"; }

while (($#)); do
    case "$1" in
        --release) release=true; profile_given=true ;;
        --debug) release=false; profile_given=true ;;
        --test) test=true ;;
        --check) check=true ;;
        --build) build_only=true ;;
        --skip-build) skip_build=true ;;
        --jobs) number "$@"; jobs=$2; shift ;;
        -h | --help) awk 'NR > 1 { if (!/^#/) exit; sub(/^# ?/, ""); print }' "$(basename "${BASH_SOURCE[0]}")"; exit 0 ;;
        *) rest+=("$1") ;;
    esac
    shift
done

if [[ -n "$jobs" ]]; then export CARGO_BUILD_JOBS=$jobs RUST_TEST_THREADS=$jobs; fi

run_cargo() { say "cargo $*"; cargo "$@"; }

# The odd expansions, here and below, keep bash 3 (macOS) quiet about empty arrays under set -u.
profile=debug
release_arg=()
if $release; then profile=release; release_arg=(--release); fi
exe=target/$profile/direct-cast

if $check || $test; then
    if $check; then
        run_cargo fmt --check
        run_cargo clippy --all-targets -- -D warnings
    fi
    if $test; then
        if ! $profile_given; then release_arg=(); fi
        run_cargo test ${release_arg[@]+"${release_arg[@]}"} ${rest[@]+"${rest[@]}"}
    fi
    exit 0
fi

if ! $skip_build; then
    run_cargo build ${release_arg[@]+"${release_arg[@]}"}
fi
if $build_only; then exit 0; fi

[[ -x "$exe" ]] || die "$exe is missing: run without --skip-build"

say "running $exe"
"$exe" ${rest[@]+"${rest[@]}"}
