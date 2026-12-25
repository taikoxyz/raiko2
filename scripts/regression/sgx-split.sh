#!/usr/bin/env bash
# Exercise the actual local HTTP service and native worker. The caller supplies
# the CI-exported 100-block fixture. Never connect to an existing provider.
set -euo pipefail
: "${RAIKO2_ETNA_TEST_REQUEST_OUTPUT:?export the Etna acceptance fixture first}"
work=$(mktemp -d)
pid=
cleanup() {
    if [[ -n "$pid" ]]; then
        kill -TERM "$pid" 2>/dev/null || true
        wait "$pid" || true
    fi
    rm -f "$work/service.log" "$work/response.json" "$work/test.log" "$work/invalid-qc.bin"
    rmdir "$work"
}
trap cleanup EXIT

# This packet passes the SP1 range checks, including the detached certificates.
export RAIKO2_ETNA_INVALID_QC_TEST_REQUEST_OUTPUT="$work/invalid-qc.bin"
cargo test --locked -p raiko2-guest-common --lib \
    etna::tests::execution::consensus::owned::acceptance::sgx_checks_embedded_qcs_even_when_required_commits_verify \
    -- --exact
test -s "$RAIKO2_ETNA_INVALID_QC_TEST_REQUEST_OUTPUT"

cargo build --locked --profile test -p raiko2-sgx-prover -p raiko2-sgx-service
target=$(cargo metadata --locked --no-deps --format-version 1 | jq -er '.target_directory')
RUST_LOG=info "$target/debug/raiko2-sgx-prover" --mode native serve --listen-addr 127.0.0.1:0 \
    --fork etna --instance-id 305419896 --etna-max-blocks 100 >"$work/service.log" 2>&1 &
pid=$!
for _ in {1..200}; do
    addr=$(sed -nE 's/.*SGX worker ready listen=(127\.0\.0\.1:[0-9]+) .*/\1/p' "$work/service.log")
    if [[ -n "$addr" ]]; then break; fi
    if ! kill -0 "$pid" 2>/dev/null; then break; fi
    sleep 0.1
done
if [[ -z "$addr" ]]; then cat "$work/service.log" >&2; exit 1; fi

# A bad payload fails just that job. The next request must reuse the session.
post() {
    curl --noproxy '*' --silent --show-error --max-time 120 --header 'Content-Type: application/octet-stream' \
        --output "$work/response.json" --write-out '%{http_code}' --data-binary "$1" "http://$addr/prove/etna"
}
[[ $(post '{}') == 400 ]]
jq -e '.status == "error" and .error.code == "INVALID_REQUEST" and .result == null' "$work/response.json" >/dev/null
[[ $(post "@$RAIKO2_ETNA_INVALID_QC_TEST_REQUEST_OUTPUT") == 400 ]]
jq -e '.error.code == "INVALID_REQUEST" and (.error.message | contains("embedded QC")) and .result == null' "$work/response.json" >/dev/null
[[ $(post "@$RAIKO2_ETNA_TEST_REQUEST_OUTPUT") == 200 ]]
kill -TERM "$pid"
wait "$pid"
pid=

# This test checks the recovered signer and statement of the actual HTTP reply
# as well as exercising the worker directly with invalid witness mutations.
RAIKO2_ETNA_TEST_NATIVE_REPLY="$work/response.json" cargo test --locked -p raiko2-sgx-runtime \
    etna::generated_fixture_independent_tests::independent_generated_etna_request_verifies_and_signs_through_native_http \
    -- --ignored --exact --nocapture 2>&1 | tee "$work/test.log"
grep -E '^test result: ok\. 1 passed; 0 failed;' "$work/test.log"
