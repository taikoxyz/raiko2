"""Score frozen block PGU predictions for one split without fitting any models."""

import argparse
import csv
import hashlib
import io
import json
from collections import Counter
from pathlib import Path


def unsigned(value):
    if not value.isascii() or not value.isdecimal():
        raise ValueError(f"expected an unsigned decimal integer, got {value!r}")
    return int(value)


def cohort(data, split, models):
    if len(set(models)) != len(models):
        raise ValueError("model names must be unique")
    reader = csv.reader(io.StringIO(data.decode("utf-8"), newline=""), strict=True)
    columns = ["split", "fold", "height", "model", "actual", "estimate"]
    if next(reader, None) != columns:
        raise ValueError(f"expected header {','.join(columns)}")

    actual, folds, seen = {}, {}, set()
    forecasts = {model: {} for model in models}
    for row in reader:
        line = reader.line_num
        if len(row) != len(columns) or any(not v or v.strip() != v for v in row):
            raise ValueError(f"line {line}: expected six nonempty fields without padding")
        group, fold, height, model, measured, predicted = row
        if group != split:
            continue
        try:
            height, measured, predicted = map(unsigned, (height, measured, predicted))
        except ValueError as error:
            raise ValueError(f"line {line}: {error}") from error
        if (model, height) in seen:
            raise ValueError(f"line {line}: duplicate {model} prediction at height {height}")
        seen.add((model, height))
        if height in actual and (actual[height] != measured or folds[height] != fold):
            raise ValueError(f"line {line}: inconsistent actual or fold at height {height}")
        actual[height], folds[height] = measured, fold
        if model in forecasts:
            forecasts[model][height] = predicted

    if not actual:
        raise ValueError(f"empty split {split!r}")
    for model, predictions in forecasts.items():
        missing = actual.keys() - predictions.keys()
        if missing:
            raise ValueError(f"{model} missing {len(missing)} heights, first {min(missing)}")
    return actual, Counter(folds.values()), forecasts


def score(actual, predictions, high, threshold, review_count):
    errors = [actual[h] - p for h, p in predictions.items()]
    under = [max(0, e) for e in errors]
    over = [max(0, -e) for e in errors]
    total = sum(actual.values())
    flagged = {h for h, p in predictions.items() if p >= threshold}
    ranked = sorted(predictions, key=lambda h: (-predictions[h], h))
    reviewed = set(ranked[:review_count])

    def misses(selected):
        missed = high - selected
        return {
            "missed": len(missed),
            "missed_excess_pgu": sum(actual[h] - threshold for h in missed),
        }

    return {
        "wape_ratio": (sum(under) + sum(over)) / total if total else None,
        "total_under_pgu": sum(under),
        "max_under_pgu": max(under),
        "total_over_pgu": sum(over),
        "max_over_pgu": max(over),
        "threshold": {"extra": len(flagged - high), **misses(flagged)},
        "budget": {
            "high_captured": len(reviewed & high),
            "low_reviewed": len(reviewed - high),
            **misses(reviewed),
        },
        "reviews_to_find_all": max(
            (i for i, h in enumerate(ranked, 1) if h in high), default=None
        ),
    }


def evaluate(data, split, models, threshold, review_count):
    actual, counts, forecasts = cohort(data, split, models)
    if threshold <= 0:
        raise ValueError("threshold must be positive")
    if not 1 <= review_count <= len(actual):
        raise ValueError(f"review count must be between 1 and {len(actual)}")
    high = {h for h, value in actual.items() if value >= threshold}
    return {
        "input_sha256": hashlib.sha256(data).hexdigest(),
        "split": split,
        "models": models,
        "fold_counts": counts,
        "block_count": len(actual),
        "total_actual_pgu": sum(actual.values()),
        "threshold_pgu": threshold,
        "high_count": len(high),
        "review_count": review_count,
        "results": {
            name: score(actual, predictions, high, threshold, review_count)
            for name, predictions in forecasts.items()
        },
    }


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("controls", type=Path)
    parser.add_argument("--split", required=True)
    parser.add_argument("--models", nargs="+", action="extend", required=True)
    parser.add_argument("--threshold", type=unsigned, required=True, help="PGU per block")
    parser.add_argument("--review-count", type=unsigned, required=True, help="blocks per split")
    args = parser.parse_args(argv)
    try:
        report = evaluate(args.controls.read_bytes(), args.split, args.models,
                          args.threshold, args.review_count)
        print(json.dumps(report, indent=2, allow_nan=False))
    except (OSError, ValueError, csv.Error, OverflowError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
