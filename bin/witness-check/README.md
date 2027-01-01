## witness-check

CLI tool to validate whether an execution witness is sufficient for stateless validation.

### Usage

Build:

```bash
cargo build -p witness-check
```

Run:

```bash
cargo run -p witness-check -- \
  --rpc-url <RPC_URL> \
  --block-number <BLOCK> \
  [--chain-id <CHAIN_ID>]
```

### Notes

- If `--chain-id` is omitted, the tool calls `eth_chainId`.
