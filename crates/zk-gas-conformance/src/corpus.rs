//! Reads taiko-mono's zk gas corpus and checks production runs against it.
//!
//! Every expectation comes from the corpus: `cases/<id>.json` (alethia-reth generated, taiko-geth
//! and Lean checked), `traces/<id>.jsonl` (Lean checked) and `guest-width-vectors.json` (Lean
//! generated). Nothing here writes or derives an expected value.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use alloy_primitives::Address;
use serde::{Deserialize, Deserializer, de};

use crate::harness::{
    CaseRun, Charge, FrameResult, FrameStatus, GuestCase, GuestOutput, HarnessInput,
};

/// File name of the Lean-generated width rows inside the corpus directory.
pub const WIDTH_FILE: &str = "guest-width-vectors.json";

/// Outcome names a Lean step result may carry.
const OUTCOMES: [&str; 6] = [
    "continue",
    "success",
    "revert",
    "halt_keep",
    "halt_spend_all",
    "new_frame",
];

/// Parses a canonical hex u64: `0x`, lowercase, no leading zeros, `0x0` for zero.
///
/// # Errors
///
/// Fails on any other spelling.
pub fn hex_u64<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
    let value = String::deserialize(deserializer)?;
    parse_hex_u64(&value)
        .ok_or_else(|| de::Error::custom(format!("expected canonical hex u64, got {value:?}")))
}

/// [`hex_u64`] for a nullable field.
fn opt_hex_u64<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<u64>, D::Error> {
    Option::<String>::deserialize(deserializer)?
        .map(|value| {
            parse_hex_u64(&value).ok_or_else(|| {
                de::Error::custom(format!("expected canonical hex u64, got {value:?}"))
            })
        })
        .transpose()
}

/// The canonical hex u64 `value`, if it is one.
fn parse_hex_u64(value: &str) -> Option<u64> {
    let digits = value.strip_prefix("0x")?;
    let canonical = !digits.is_empty()
        && digits.len() <= 16
        && !(digits.len() > 1 && digits.starts_with('0'))
        && digits
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
    canonical
        .then(|| u64::from_str_radix(digits, 16).ok())
        .flatten()
}

/// A harness vector file; metadata fields are checked by the corpus's `check.py` and ignored.
#[derive(Debug, Deserialize)]
struct CaseFile {
    /// Vector id, equal to the file name.
    id: String,
    /// `block` or `harness`.
    layer: String,
    /// The single call frame to run.
    input: HarnessInput,
    /// Expected outputs.
    expected: Option<FrameExpected>,
}

/// A harness vector's expected outputs.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FrameExpected {
    /// Frame zk gas; `None` for `zk_limit`.
    #[serde(deserialize_with = "opt_hex_u64")]
    frame_zk_gas: Option<u64>,
    /// How the frame ended.
    status: FrameStatus,
}

/// One line of a harness trace (trace schema v1). Fields no comparison reads are ignored.
#[derive(Debug, Deserialize)]
#[serde(tag = "e", rename_all = "snake_case")]
enum TraceLine {
    /// An interpreter step.
    Step {
        /// Call depth.
        d: u64,
        /// Program counter.
        pc: u64,
        /// Opcode.
        op: u8,
        /// Gas before the step.
        #[serde(deserialize_with = "hex_u64")]
        gas: u64,
        /// The top stack items, top first.
        stack: Vec<String>,
        /// Gas after the step.
        #[serde(deserialize_with = "hex_u64")]
        gas_after: u64,
        /// Whether the step opened a frame.
        spawn: bool,
        /// The zk gas charged.
        #[serde(deserialize_with = "hex_u64")]
        zk: u64,
        /// The meter's verdict.
        ok: bool,
        /// Whether the step was metered.
        charged: bool,
    },
    /// A precompile run.
    Precompile {
        /// The call's code address.
        addr: Address,
        /// Gas supplied.
        #[serde(deserialize_with = "hex_u64")]
        supplied: u64,
        /// Gas left.
        #[serde(deserialize_with = "hex_u64")]
        left: u64,
        /// Whether it returned without halting.
        success: bool,
        /// The zk gas charged.
        #[serde(deserialize_with = "hex_u64")]
        zk: u64,
        /// The meter's verdict.
        ok: bool,
    },
    /// The end of a harness run.
    FrameEnd {
        /// How the frame ended.
        status: FrameStatus,
        /// The frame's zk gas; `None` for `zk_limit`.
        #[serde(deserialize_with = "opt_hex_u64")]
        frame_zk: Option<u64>,
    },
}

/// The Lean-generated width rows file.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WidthCorpus {
    /// Must be 1.
    schema_version: u64,
    /// Must be `unzen`.
    schedule: String,
    /// The width-sensitive steps.
    rows: Vec<WidthRow>,
}

/// One width-sensitive step and Lean's result for it on each target.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WidthRow {
    /// Corpus vector id.
    pub vector: String,
    /// Line index of the step in `traces/<vector>.jsonl`.
    pub event: usize,
    /// The step's opcode, copied from the trace line.
    pub op: u8,
    /// The step's gas before, copied from the trace line.
    #[serde(deserialize_with = "hex_u64")]
    pub gas: u64,
    /// The step's stack, copied from the trace line.
    pub stack: Vec<String>,
    /// Lean step model with a 64-bit `usize`.
    pub usize64: StepModel,
    /// Lean step model with a 32-bit `usize` and revm's own instructions.
    pub usize32: StepModel,
    /// Lean step model with a 32-bit `usize` and alethia-reth's wide-length adapter.
    pub alethia32: StepModel,
}

/// Lean's result for one step on one target.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StepModel {
    /// Gas after the step.
    #[serde(deserialize_with = "hex_u64")]
    pub gas_after: u64,
    /// The step's zk gas charge.
    #[serde(deserialize_with = "hex_u64")]
    pub zk: u64,
    /// Lean `Outcome` in snake case.
    pub outcome: String,
    /// Lean branch name.
    pub branch: String,
}

impl WidthRow {
    /// `vector#event`, for messages.
    fn name(&self) -> String {
        format!("{}#{}", self.vector, self.event)
    }
}

/// Parses and validates the width rows file text.
///
/// # Errors
///
/// Fails on a schema violation, unsorted or duplicate rows, a row whose 32-bit and 64-bit gas
/// agree (not width-sensitive), and a row whose adapted 32-bit result differs from the 64-bit one.
pub fn parse_width_rows(text: &str) -> Result<Vec<WidthRow>, String> {
    let corpus: WidthCorpus = serde_json::from_str(text).map_err(|err| err.to_string())?;
    if corpus.schema_version != 1 {
        return Err(format!(
            "unsupported width schema version {}",
            corpus.schema_version
        ));
    }
    if corpus.schedule != "unzen" {
        return Err(format!("unsupported width schedule {}", corpus.schedule));
    }
    if corpus.rows.is_empty() {
        return Err("width corpus must contain at least one row".to_owned());
    }
    for pair in corpus.rows.windows(2) {
        if (pair[0].vector.as_bytes(), pair[0].event) >= (pair[1].vector.as_bytes(), pair[1].event)
        {
            return Err(format!("rows not strictly sorted at {}", pair[1].name()));
        }
    }
    for row in &corpus.rows {
        for (target, model) in [
            ("usize64", &row.usize64),
            ("usize32", &row.usize32),
            ("alethia32", &row.alethia32),
        ] {
            if !OUTCOMES.contains(&model.outcome.as_str()) || model.branch.is_empty() {
                return Err(format!(
                    "{}: {target}: bad outcome {:?} or empty branch",
                    row.name(),
                    model.outcome
                ));
            }
        }
        if row.usize32.gas_after == row.usize64.gas_after {
            return Err(format!(
                "{}: usize32 and usize64 agree, so the row is not width-sensitive",
                row.name()
            ));
        }
        if row.alethia32 != row.usize64 {
            return Err(format!(
                "{}: Lean's adapted 32-bit result {:?} differs from the 64-bit one {:?}",
                row.name(),
                row.alethia32,
                row.usize64
            ));
        }
    }
    Ok(corpus.rows)
}

/// The width rows of a corpus with the harness vectors and traces they point into.
#[derive(Debug)]
pub struct WidthSuite {
    /// Validated rows, bound to their trace lines.
    rows: Vec<WidthRow>,
    /// Each referenced vector, by id.
    vectors: BTreeMap<String, Vector>,
}

/// One referenced harness vector.
#[derive(Debug)]
struct Vector {
    /// Its input.
    input: HarnessInput,
    /// Its expected frame result.
    expected: FrameExpected,
    /// Its committed trace.
    trace: Vec<TraceLine>,
}

/// What a successful [`WidthSuite::check`] covered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WidthSummary {
    /// Vectors executed.
    pub vectors: usize,
    /// Width rows checked.
    pub rows: usize,
    /// Charges compared with the committed traces.
    pub charges: usize,
}

impl WidthSuite {
    /// Loads `<dir>/guest-width-vectors.json` and every vector its rows name, and binds each row
    /// to its trace line.
    ///
    /// # Errors
    ///
    /// Fails when a file is missing or malformed, a vector is not a harness vector with expected
    /// values, or a row does not match its trace line.
    pub fn load(dir: &Path) -> Result<Self, String> {
        let path = dir.join(WIDTH_FILE);
        let text = read(&path)?;
        let rows = parse_width_rows(&text).map_err(|err| format!("{}: {err}", path.display()))?;
        let mut vectors = BTreeMap::new();
        for row in &rows {
            if !vectors.contains_key(&row.vector) {
                vectors.insert(row.vector.clone(), load_vector(dir, &row.vector)?);
            }
        }
        let suite = Self { rows, vectors };
        for row in &suite.rows {
            suite.bind(row)?;
        }
        Ok(suite)
    }

    /// The referenced vectors as guest input, sorted by id.
    #[must_use]
    pub fn guest_cases(&self) -> Vec<GuestCase> {
        self.vectors
            .iter()
            .map(|(id, vector)| GuestCase {
                id: id.clone(),
                input: vector.input.clone(),
            })
            .collect()
    }

    /// Checks one target's runs: every vector's frame result and charges against its expected
    /// values and committed trace, and every row's step against Lean's adapted 32-bit result.
    ///
    /// # Errors
    ///
    /// Fails on the first mismatch, naming the vector and the line or row.
    pub fn check(&self, output: &GuestOutput, pointer_width: u32) -> Result<WidthSummary, String> {
        if output.pointer_width != pointer_width {
            return Err(format!(
                "runs came from a {}-bit target, expected {pointer_width}-bit",
                output.pointer_width
            ));
        }
        let ids: Vec<&String> = output.runs.iter().map(|run| &run.id).collect();
        if !ids.iter().copied().eq(self.vectors.keys()) {
            return Err(format!(
                "run ids {ids:?} differ from the vectors {:?}",
                self.vectors.keys()
            ));
        }
        let mut charges = 0;
        for run in &output.runs {
            check_run(&self.vectors[&run.id], run).map_err(|err| format!("{}: {err}", run.id))?;
            charges += run.charges.len();
        }
        let runs: BTreeMap<&String, &CaseRun> =
            output.runs.iter().map(|run| (&run.id, run)).collect();
        for row in &self.rows {
            check_row(row, runs[&row.vector])?;
        }
        Ok(WidthSummary {
            vectors: self.vectors.len(),
            rows: self.rows.len(),
            charges,
        })
    }

    /// Requires `row` to copy its trace line and its 64-bit result to equal that line's.
    fn bind(&self, row: &WidthRow) -> Result<(), String> {
        let trace = &self.vectors[&row.vector].trace;
        let Some(TraceLine::Step {
            op,
            gas,
            stack,
            gas_after,
            zk,
            ..
        }) = trace.get(row.event)
        else {
            return Err(format!("{}: no step at that trace line", row.name()));
        };
        if (row.op, row.gas, &row.stack) != (*op, *gas, stack) {
            return Err(format!(
                "{}: row copies op {} gas {:#x} stack {:?}, the trace has op {op} gas {gas:#x} stack {stack:?}",
                row.name(),
                row.op,
                row.gas,
                row.stack
            ));
        }
        if (row.usize64.gas_after, row.usize64.zk) != (*gas_after, *zk) {
            return Err(format!(
                "{}: usize64 gas_after {:#x} zk {:#x}, the trace has gas_after {gas_after:#x} zk {zk:#x}",
                row.name(),
                row.usize64.gas_after,
                row.usize64.zk
            ));
        }
        Ok(())
    }
}

/// Requires the run's step at `row` to match Lean's adapted 32-bit result.
fn check_row(row: &WidthRow, run: &CaseRun) -> Result<(), String> {
    match run.charges.get(row.event) {
        Some(Charge::Step {
            op, gas_after, zk, ..
        }) if (*op, *gas_after, *zk) == (row.op, row.alethia32.gas_after, row.alethia32.zk) => {
            Ok(())
        }
        other => Err(format!(
            "{}: production step {other:?}, Lean alethia32 has gas_after {:#x} zk {:#x}",
            row.name(),
            row.alethia32.gas_after,
            row.alethia32.zk
        )),
    }
}

/// Compares one run with its vector's expected values and committed trace.
fn check_run(vector: &Vector, run: &CaseRun) -> Result<(), String> {
    let expected = &vector.expected;
    let frame_matches = expected.status == run.frame.status
        && (expected.status == FrameStatus::ZkLimit
            || expected.frame_zk_gas == run.frame.frame_zk_gas);
    if !frame_matches {
        return Err(format!(
            "expected {expected:?}, production ran {:?}",
            run.frame
        ));
    }
    let Some((TraceLine::FrameEnd { status, frame_zk }, lines)) = vector.trace.split_last() else {
        return Err("the committed trace does not end with frame_end".to_owned());
    };
    if (FrameResult {
        frame_zk_gas: *frame_zk,
        status: *status,
    }) != run.frame
    {
        return Err(format!(
            "trace frame_end {status:?} {frame_zk:?}, production ran {:?}",
            run.frame
        ));
    }
    if lines.len() != run.charges.len() {
        return Err(format!(
            "trace has {} charges, production reported {}",
            lines.len(),
            run.charges.len()
        ));
    }
    for (index, (line, charge)) in lines.iter().zip(&run.charges).enumerate() {
        if !charge_matches(line, charge) {
            return Err(format!(
                "line {index}: trace {line:?}, production {charge:?}"
            ));
        }
    }
    Ok(())
}

/// Whether a production charge equals a committed trace line in every field both record.
fn charge_matches(line: &TraceLine, charge: &Charge) -> bool {
    let expected = match *line {
        TraceLine::Step {
            d,
            pc,
            op,
            gas,
            gas_after,
            spawn,
            zk,
            ok,
            charged: true,
            ..
        } => Charge::Step {
            depth: d,
            pc,
            op,
            gas,
            gas_after,
            spawn,
            zk,
            ok,
        },
        TraceLine::Precompile {
            addr,
            supplied,
            left,
            success,
            zk,
            ok,
        } => Charge::Precompile {
            address: addr,
            supplied,
            left,
            success,
            zk,
            ok,
        },
        TraceLine::Step { charged: false, .. } | TraceLine::FrameEnd { .. } => return false,
    };
    *charge == expected
}

/// Loads `cases/<id>.json` and `traces/<id>.jsonl`.
fn load_vector(dir: &Path, id: &str) -> Result<Vector, String> {
    let case_path = dir.join("cases").join(format!("{id}.json"));
    let case: CaseFile = serde_json::from_str(&read(&case_path)?)
        .map_err(|err| format!("{}: {err}", case_path.display()))?;
    if case.id != id || case.layer != "harness" {
        return Err(format!(
            "{}: expected harness vector {id}, got {} {}",
            case_path.display(),
            case.layer,
            case.id
        ));
    }
    let expected = case
        .expected
        .ok_or_else(|| format!("{}: no expected values", case_path.display()))?;
    let trace_path: PathBuf = dir.join("traces").join(format!("{id}.jsonl"));
    let trace = read(&trace_path)?
        .lines()
        .enumerate()
        .map(|(index, line)| {
            serde_json::from_str(line)
                .map_err(|err| format!("{}:{index}: {err}", trace_path.display()))
        })
        .collect::<Result<_, _>>()?;
    Ok(Vector {
        input: case.input,
        expected,
        trace,
    })
}

/// Reads a corpus file.
fn read(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|err| format!("{}: {err}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROW: &str = concat!(
        r#"{"vector":"v","event":0,"op":32,"gas":"0x64","stack":["0x0","0x100000000"],"#,
        r#""usize64":{"gas_after":"0x0","zk":"0x64","outcome":"halt_spend_all","branch":"b64"},"#,
        r#""usize32":{"gas_after":"0x46","zk":"0x1e","outcome":"halt_keep","branch":"b32"},"#,
        r#""alethia32":{"gas_after":"0x0","zk":"0x64","outcome":"halt_spend_all","branch":"b64"}}"#,
    );

    fn corpus(rows: &[String]) -> String {
        format!(
            r#"{{"schema_version":1,"schedule":"unzen","rows":[{}]}}"#,
            rows.join(",")
        )
    }

    fn row() -> String {
        ROW.to_owned()
    }

    #[test]
    fn hex_u64_is_canonical_only() {
        assert_eq!(parse_hex_u64("0x0"), Some(0));
        assert_eq!(parse_hex_u64("0xffffffffffffffff"), Some(u64::MAX));
        for bad in [
            "",
            "0x",
            "0X1",
            "0x01",
            "0xA",
            "1",
            "0x10000000000000000",
            "0xg",
        ] {
            assert_eq!(parse_hex_u64(bad), None, "accepted {bad:?}");
        }
    }

    #[test]
    fn width_rows_accept_a_valid_row() {
        let rows = parse_width_rows(&corpus(&[row()])).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].alethia32.gas_after, 0);
    }

    #[test]
    fn width_rows_reject_rows_lean_does_not_vouch_for() {
        let cases = [
            ("not width-sensitive", row().replace(r#""gas_after":"0x46""#, r#""gas_after":"0x0""#)),
            (
                "adapter differs from 64-bit",
                row().replace(r#""alethia32":{"gas_after":"0x0""#, r#""alethia32":{"gas_after":"0x46""#),
            ),
            (
                "adapter branch differs",
                row().replace(r#""zk":"0x64","outcome":"halt_spend_all","branch":"b64"}}"#, r#""zk":"0x64","outcome":"halt_spend_all","branch":"other"}}"#),
            ),
            ("unknown outcome", row().replace(r#""outcome":"halt_keep""#, r#""outcome":"halted""#)),
            ("unknown field", row().replace(r#""event":0"#, r#""event":0,"extra":1"#)),
            ("non-canonical hex", row().replace(r#""gas":"0x64""#, r#""gas":"0x064""#)),
            ("missing target", row().replace(r#","alethia32":{"gas_after":"0x0","zk":"0x64","outcome":"halt_spend_all","branch":"b64"}"#, "")),
        ];
        for (what, changed) in cases {
            assert_ne!(changed, row(), "{what}: fixture edit did not apply");
            assert!(
                parse_width_rows(&corpus(&[changed])).is_err(),
                "accepted: {what}"
            );
        }
    }

    #[test]
    fn width_rows_reject_bad_envelopes() {
        assert!(parse_width_rows(&corpus(&[])).is_err());
        assert!(
            parse_width_rows(&corpus(&[row(), row()])).is_err(),
            "duplicate row"
        );
        let later = row().replace(r#""event":0"#, r#""event":1"#);
        assert!(
            parse_width_rows(&corpus(&[later.clone(), row()])).is_err(),
            "unsorted rows"
        );
        assert!(parse_width_rows(&corpus(&[row(), later])).is_ok());
        let text = corpus(&[row()]);
        for (from, to) in [
            (r#""schema_version":1"#, r#""schema_version":2"#),
            (r#""schedule":"unzen""#, r#""schedule":"etna""#),
            (r#""rows":["#, r#""extra":0,"rows":["#),
        ] {
            assert!(
                parse_width_rows(&text.replace(from, to)).is_err(),
                "accepted {to}"
            );
        }
    }

    fn step_line(gas_after: u64, zk: u64) -> TraceLine {
        TraceLine::Step {
            d: 1,
            pc: 2,
            op: 32,
            gas: 0x64,
            stack: vec!["0x0".to_owned(), "0x100000000".to_owned()],
            gas_after,
            spawn: false,
            zk,
            ok: true,
            charged: true,
        }
    }

    fn step_charge(gas_after: u64, zk: u64) -> Charge {
        Charge::Step {
            depth: 1,
            pc: 2,
            op: 32,
            gas: 0x64,
            gas_after,
            spawn: false,
            zk,
            ok: true,
        }
    }

    fn suite() -> WidthSuite {
        let rows = parse_width_rows(&corpus(&[row()])).unwrap();
        let vector = Vector {
            input: serde_json::from_str(
                r#"{"alloc":{},"caller":"0x0000000000000000000000000000000000000001",
                "to":"0x0000000000000000000000000000000000000002","frame_gas":"0x64",
                "zk_block_limit":"0x5f5e100","number":"0x1","timestamp":"0xc",
                "coinbase":"0x0000000000000000000000000000000000000003"}"#,
            )
            .unwrap(),
            expected: FrameExpected {
                frame_zk_gas: Some(0x64),
                status: FrameStatus::Halt,
            },
            trace: vec![
                step_line(0, 0x64),
                TraceLine::FrameEnd {
                    status: FrameStatus::Halt,
                    frame_zk: Some(0x64),
                },
            ],
        };
        WidthSuite {
            rows,
            vectors: BTreeMap::from([("v".to_owned(), vector)]),
        }
    }

    fn output(charge: Charge, frame_zk_gas: u64) -> GuestOutput {
        GuestOutput {
            pointer_width: 32,
            runs: vec![CaseRun {
                id: "v".to_owned(),
                frame: FrameResult {
                    frame_zk_gas: Some(frame_zk_gas),
                    status: FrameStatus::Halt,
                },
                charges: vec![charge],
            }],
        }
    }

    #[test]
    fn suite_binds_rows_to_trace_lines() {
        let mut suite = suite();
        assert!(suite.bind(&suite.rows[0]).is_ok());
        suite.vectors.get_mut("v").unwrap().trace[0] = step_line(0, 0x63);
        assert!(
            suite.bind(&suite.rows[0]).is_err(),
            "usize64 must equal the trace line"
        );
        suite.vectors.get_mut("v").unwrap().trace[0] = step_line(0, 0x64);
        suite.rows[0].stack.pop();
        assert!(
            suite.bind(&suite.rows[0]).is_err(),
            "the row must copy the trace stack"
        );
    }

    #[test]
    fn suite_accepts_matching_runs_only() {
        let suite = suite();
        let summary = suite
            .check(&output(step_charge(0, 0x64), 0x64), 32)
            .unwrap();
        assert_eq!(
            summary,
            WidthSummary {
                vectors: 1,
                rows: 1,
                charges: 1
            }
        );
        assert!(
            suite
                .check(&output(step_charge(0, 0x64), 0x64), 64)
                .is_err(),
            "pointer width"
        );
        // A step that keeps its gas, as an unadapted 32-bit build would, fails the trace and the row.
        assert!(
            suite
                .check(&output(step_charge(0x46, 0x1e), 0x1e), 32)
                .is_err()
        );
        assert!(
            suite
                .check(&output(step_charge(0, 0x64), 0x65), 32)
                .is_err(),
            "frame zk gas"
        );
        let mut extra = output(step_charge(0, 0x64), 0x64);
        extra.runs[0].charges.push(step_charge(0, 0));
        assert!(suite.check(&extra, 32).is_err(), "extra charge");
        let mut renamed = output(step_charge(0, 0x64), 0x64);
        renamed.runs[0].id = "w".to_owned();
        assert!(suite.check(&renamed, 32).is_err(), "unknown vector");
    }
}
