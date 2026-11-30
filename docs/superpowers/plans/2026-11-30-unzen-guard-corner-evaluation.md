# Unzen guard corner-case evaluation implementation plan

> **For agentic workers:** Use subagent-driven-development with independent numerical verification and adversarial review.

**Goal:** Evaluate the existing corner-case evidence fairly across raw Unzen, the frozen simplified reserve profiles and the complete model's node score, then decide whether the simplified candidate should become the preferred research path.

**Architecture:** Preserve all coefficients and programs. Reuse the frozen 322-input results, inventory additional same-program Atlas mechanism panels, replay canonical inputs natively once where current scores are missing, and compare the resulting receipts with retained actual SP1 reports. A small file-only reporting tool derives family summaries and admission frontiers; no pricing implementation is duplicated.

**Tech Stack:** Existing Python environment, file-only native collector CLI, immutable JSON evidence and Markdown.

**Spec:** `../specs/2026-11-29-unzen-guard-experiment.md` plus the decision contract below.

## Global constraints

- No coefficient refit, new SP1 sampling, guest/ELF/VK build, activation, deployment or existing PR merge.
- Compare research ELF b76baf2e0f3fa3fe6f8a20fe53dbf82f58601ed14b370dfc0f8d31db2069e034 / SDK6.3.0; separate other programs and unmeasured rows.
- Raw Unzen has its own unit. Do not call its raw score PGU or compare it directly with PGU deficits.
- Block-cap observations use receipt-qualified single-block proposals at no more than30M charged EVM gas. Keep whole multi-block actuals whole.
- A measured actual-minus-quote gap strictly greater than2B PGU within that block envelope is the existing high-priority threshold. Report smaller residuals too; sample bounds are not global certificates or linear gas extrapolations.
- Preserve both frozen simplified profiles. Normal packing is the retained50-proposal/9600-block quote-only set; it is not a transaction rejection-rate experiment.
- Current disk is constrained: reuse local extracted fixtures, stream small archives only when needed, keep one transient decompressed input, no Cargo builds or redundant large extraction.

## Decision contract

The candidate is competitive if it preserves the demonstrated high-workload protections, exposes no newly measured high-priority gap, and has comparable historical compatibility/observed workload frontiers with lower measurement complexity. Evaluate the complete envelope of existing observations, not only the illustrative3.6B point or average error. Report the exact populations, missing mechanisms, thresholds and profile differences. If evidence supports it, designate simplified Unzen plus reserves as the preferred research direction; retain full-model reference data and keep production activation/limits and fresh holdout as separate gates. Do not force that conclusion if additional corners contradict it.

## Review focus

1. Mismatched program/input/public-output joins must be rejected or explicitly unavailable.
2. Repeated aliases must not inflate canonical sample or mechanism counts.
3. Missing current node/guard prices and failed replay must never become zero or a passing sample.
4. Multi-block actuals and header-only gas must not enter single-block capacity maxima.
5. Retrospectively selected frontiers must remain labelled opened-data diagnostics, not chosen production limits.

## Tasks

- [x] Inventory missing measured mechanism panels and verify local artifact identities; freeze the added selection before repricing.
- [x] Run bounded native collection on the frozen added canonical inputs; validate raw actual/program/public/gas evidence without resampling.
- [x] Add `bin/zkgas/bench/unzen_guard_corner_report.py` and focused tests before implementation. Produce deterministic family, literal residual, fixed-cap, historical-normalized and full observed-frontier summaries using explicit units.
- [x] Independently recompute key numbers and review complete source/data/report; fix material findings and recheck.
- [ ] Record the evidence-backed model choice and limitations, commit the reusable tool/small data/documentation, update the local working log. Preserve production defaults and old PRs.
