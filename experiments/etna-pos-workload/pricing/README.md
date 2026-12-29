# V4A · Compare block workload forecasts

Use this offline check to decide whether collecting more counters changes which blocks
receive attention. Supply already frozen predictions and measured labels for the **same**
program and workload unit. No model training, guest, chain connection or proof is needed.
The tool uses only the Python standard library.

## Quick check

Run from this directory with a Python 3.11+ environment. The small example shows how a
model can put the heavy block first while underestimating its cost enough to miss an alert.

```sh
python -B -m unittest discover -s ../tests -p test_pricing.py -v
(
  demo=$(mktemp)
  trap 'rm -f "$demo"' EXIT
  printf '%s\n' 'split,fold,height,model,actual,estimate' \
    'demo,f,8,A,12,9' 'demo,f,9,A,5,6' > "$demo"
  python -B evaluate.py "$demo" --split demo --models A --threshold 10 --review-count 1
)
```

Expect `threshold.missed = 1`, `budget.missed = 0` and `reviews_to_find_all = 1`.

## Inputs and scope

Supply one UTF-8 CSV with the exact header above. Names are case sensitive. Height, actual
and estimate are unsigned decimal integers. Use block PGU from a pinned execution report
for actual and predictions in the same unit for estimate. Never pass raw EVM gas as PGU.
Keep the network, input identities, guest and SDK fixed across the comparison.

You can repeat `--models` to extend the comparison. Each name must appear exactly once.
The reader checks row shape throughout the file. Within the selected split it rejects
duplicate model/height keys, inconsistent labels or folds, and any requested model that
does not cover the union of heights. Each height appears in one fold per split. The report
pools the folds for that split. Do not sum overlapping splits. Check the file digest and
expected cohort size independently. The scorer cannot detect a missing block common to
all models, mixed programs, or training leakage.

For the historical comparison, set `CONTROLS` to the archived `l1/controls.csv` from
`fixtures/benchmarks/etna-zkgas-v3-v1` in Raiko2 Atlas if available. The full input SHA-256
is `2719b9d57a2c6dbb4b0fe5d33abcff81a8438ae0c754118cddd6b64757cec466`.
That panel was already examined during research. It tests the evaluation method and
provides a reference for later, unseen data.

```sh
python -B evaluate.py "$CONTROLS" --split 9 --models G GW QH2 P \
  --threshold 1000000000 --review-count 4
```

The first nine Ethereum blocks calibrated forecasts for the following 22. G uses gas,
GW adds final state updates, and QH2 uses user interpreter steps and one weighted
read/write count. P is an alternate tariff proxy on the original execution. All four
are predictions fitted previously. Use the same file to check sensitivity at 0.8, 1.0
and 1.2 billion PGU with review counts of 2, 4 and 6. Keep every result. The observation
line and review budget are experimental settings with no admission or consensus effect.

## Reading the JSON

- A block is high when the measured value is at least the threshold. `threshold`
  selects all predictions at or above it. `extra` counts selected low blocks.
- `budget` examines exactly the requested number of blocks across the split, largest
  prediction first, breaking ties by lower numeric height. This requires a complete
  batch. It does not simulate online block construction. `high_captured` and
  `low_reviewed` partition that budget. `reviews_to_find_all` gives the last high
  block's one-based rank, or null when there are none.
- Each selection reports how many high blocks were missed and the sum of their
  **measured PGU above the line**. A missed block exactly on the line adds zero excess.
- Underestimates and overestimates are separate positive magnitudes across all blocks,
  with totals and maxima. `wape_ratio` divides total absolute error by total actual PGU.
  It is null for zero total actual PGU. Multiply by 100 for a percentage.

Track the cost of collecting counters separately. Ranking quality, classification
accuracy and actual proof delivery answer different questions. Check new workloads
and collection overhead before choosing a meter. Verify sustained prover capacity
with independent service measurements.
