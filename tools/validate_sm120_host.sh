#!/usr/bin/env bash
# Run inside the isolated source/project snapshot on the authorized CUDA host.
# Usage: bash tools/validate_sm120_host.sh <isolated-workspace> <fresh-run-name>
set -euo pipefail
if [[ $# != 2 || ! "$2" =~ ^[A-Za-z0-9_-]+$ ]]; then
    printf '%s\n' 'Usage: validate_sm120_host.sh <isolated-workspace> <fresh-run-name>' >&2
    exit 2
fi
work=$(realpath "$1")
run="$work/$2"
project=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
export RUSTUP_HOME="$work/rustup"
export CARGO_HOME="$work/cargo"
if [[ -x "$work/toolchain/bin/rustc" ]]; then
    export PATH="$work/toolchain/bin:$PATH"
else
    export PATH="$CARGO_HOME/bin:$PATH"
fi
export CARGO_NET_OFFLINE=true
export CARGO_BUILD_JOBS=4
mkdir "$run"  # Deliberately refuses an existing run, preventing mixed/stale results.
cd "$project"
# Record the exact source snapshot used, including the CRLF-safe preparation runner.
find crates xtask tools corpus .cargo -type f ! -path '*/__pycache__/*' ! -name '*.pyc' -print0 \
    | sort -z | xargs -0 sha256sum > "$run/source.sha256"
sha256sum Cargo.toml Cargo.lock rust-toolchain.toml >> "$run/source.sha256"
rustc --version | tee "$run/rustc.log"
cargo --version | tee "$run/cargo.log"
cargo fmt --all -- --check 2>&1 | tee "$run/fmt.log"
cargo test --workspace --locked 2>&1 | tee "$run/tests.log"
cargo clippy --workspace --all-targets --locked -- -D warnings 2>&1 | tee "$run/clippy.log"
python3 -I -m unittest discover -s tools -p 'test_*.py' -v 2>&1 | tee "$run/python-tests.log"
cargo build --workspace --release --locked 2>&1 | tee "$run/build.log"
python3 -I tools/prepare_sm120.py \
    --manifest corpus/sm120-seeds.json \
    --source-root "$work/source/inputs" \
    --cuda-home /usr/local/cuda-12.8 \
    --nvsasm "$project/target/release/nvsasm" \
    --output "$run/corpus" 2>&1 | tee "$run/preparation.log"
printf '%s\n' 'Offline preparation finished. Strict SASS assembly remains blocked; no GPU kernels were executed.'
