import hashlib
import io
import json
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "pricing"))
from evaluate import evaluate, main


HEADER = b"split,fold,height,model,actual,estimate\n"
PAIR = b"s,f,2,A,10,8\ns,f,2,B,10,12\n"


class EvaluationTests(unittest.TestCase):
    def test_multiple_reviews_with_a_tie_at_the_cutoff(self):
        data = HEADER + b"s,f,10,A,21,14\ns,f,9,A,7,16\ns,f,2,A,13,14\ns,f,12,A,4,1\n"
        result = evaluate(data, "s", ["A"], 10, 2)["results"]["A"]
        self.assertEqual(result["budget"], {
            "high_captured": 1, "low_reviewed": 1, "missed": 1, "missed_excess_pgu": 11,
        })
        self.assertEqual(result["reviews_to_find_all"], 3)

    def test_threshold_and_review_are_distinct(self):
        data = HEADER + b"s,f,2,A,16,12\ns,f,3,A,13,11\ns,f,5,A,19,9\n"
        result = evaluate(data, "s", ["A"], 10, 1)["results"]["A"]
        self.assertEqual(result["threshold"]["missed_excess_pgu"], 9)
        self.assertEqual(result["budget"]["missed_excess_pgu"], 12)
        self.assertEqual(result["budget"]["missed"], 2)

    def test_ties_and_threshold_equality(self):
        # Numeric height breaks the tie between 2 and 10, regardless of input order.
        data = HEADER + (
            b"s,a,10,A,9,10\ns,b,2,A,10,10\ns,a,8,A,15,6\ns,a,7,A,10,8\n"
            b"other,a,10,A,20,20\n"
        )
        report = evaluate(data, "s", ["A"], 10, 1)
        self.assertEqual(report["input_sha256"], hashlib.sha256(data).hexdigest())
        self.assertEqual(report["fold_counts"], {"a": 3, "b": 1})
        self.assertEqual(report["high_count"], 3)
        self.assertEqual(report["results"]["A"], {
            "wape_ratio": 12 / 44,
            "total_under_pgu": 11,
            "max_under_pgu": 9,
            "total_over_pgu": 1,
            "max_over_pgu": 1,
            "threshold": {"extra": 1, "missed": 2, "missed_excess_pgu": 5},
            "budget": {
                "high_captured": 1, "low_reviewed": 0, "missed": 2, "missed_excess_pgu": 5,
            },
            "reviews_to_find_all": 4,
        })

    def test_no_high_and_zero_actual(self):
        report = evaluate(HEADER + b"s,f,2,A,0,12\n", "s", ["A"], 10, 1)
        result = report["results"]["A"]
        self.assertIsNone(result["wape_ratio"])
        self.assertIsNone(result["reviews_to_find_all"])
        self.assertEqual(result["budget"]["low_reviewed"], 1)
        self.assertEqual(result["threshold"]["extra"], 1)

    def test_integer_precision(self):
        data = HEADER + (
            b"s,f,1,A,0,9007199254740992\ns,f,2,A,9007199254740993,9007199254740993\n"
        )
        result = evaluate(data, "s", ["A"], 9007199254740993, 1)["results"]["A"]
        self.assertEqual(result["reviews_to_find_all"], 1)
        self.assertEqual(result["threshold"]["extra"], 0)

    def test_reject_invalid_cohorts(self):
        for rows in [
            b"", PAIR * 2, PAIR + b"s,g,02,A,10,8\n", PAIR.replace(b"f,2,B", b"g,2,B"),
            PAIR.replace(b"B,10", b"B,9"), PAIR.replace(b"s,f,2,B", b"other,f,2,B"),
            PAIR + b"s,f,3,A,20,12\n", PAIR + b"s,f,3,C,20,12\n",
            PAIR.replace(b",f,", b",,"), PAIR.replace(b",8", b",8,1"),
            PAIR.replace(b",8", b",8.0"), PAIR.replace(b",10", b",-10"),
            PAIR.replace(b",2,", b",1_2,"),
        ]:
            with self.subTest(rows=rows), self.assertRaises(ValueError):
                evaluate(HEADER + rows, "s", ["A", "B"], 10, 1)
        with self.assertRaises(ValueError):
            evaluate(PAIR, "s", ["A", "B"], 10, 1)

    def test_repeated_model_flags(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "controls.csv"
            path.write_bytes(HEADER + PAIR)
            args = [str(path), "--split", "s", "--threshold", "10", "--review-count", "1"]
            with redirect_stdout(io.StringIO()) as out:
                main(args + ["--models", "A", "--models", "B"])
            report = json.loads(out.getvalue())
            self.assertEqual(report["models"], ["A", "B"])
            self.assertEqual(set(report["results"]), {"A", "B"})
            for first, message in [("B", "unique"), ("C", "C missing")]:
                with self.subTest(first=first), redirect_stdout(io.StringIO()) as out, \
                        redirect_stderr(io.StringIO()) as err, self.assertRaises(SystemExit):
                    main(args + ["--models", first, "--models", "B"])
                self.assertEqual(out.getvalue(), "")
                self.assertIn(message, err.getvalue())

    def test_cli(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "controls.csv"
            path.write_bytes(HEADER + PAIR)
            args = [str(path), "--split", "s", "--models", "A", "B",
                    "--threshold", "10", "--review-count", "1"]
            with redirect_stdout(io.StringIO()) as out:
                main(args)
            results = json.loads(out.getvalue())["results"]
            self.assertEqual(results["A"]["threshold"]["missed"], 1)
            self.assertEqual(results["B"]["threshold"]["missed"], 0)
            for index, bad in [(5, "A"), (7, "0"), (7, "1e2"), (9, "0"), (9, "2")]:
                invalid = args.copy()
                invalid[index] = bad
                with self.subTest(args=invalid), redirect_stdout(io.StringIO()) as out, \
                        redirect_stderr(io.StringIO()) as err, self.assertRaises(SystemExit):
                    main(invalid)
                self.assertEqual(out.getvalue(), "")
                self.assertIn("error:", err.getvalue())


if __name__ == "__main__":
    unittest.main()
