# Follow-ups found by the review-notes sweep (CMAP) — fix each with a test that fails without the fix; say why if one does not hold

## PDF ToUnicode CMap that fails to decode is charged the full 16 MB on every page
PR #141 (TEAM-89), modules/e2e/src/compare.rs:376. In `charge_fonts`, `Err(_) => budget.decoded(limit)` charges the whole per-stream limit for any decode failure, and every page that names the font charges it again. A legitimate PDF with one such font therefore passes the 500 MB page budget after about 32 pages and is reported `unreadable`, even though lopdf could read the text through /Encoding. Why it matters: a valid expected-result comparison fails falsely. TEAM-92 and TEAM-97 moved the comparison into a limited child process but left this charge as it was. Suggested ticket: 'Expected-result comparison: charge a failed ToUnicode CMap by the bytes actually decoded, or once per document'.

Evidence: PR 141 review 2026-12-09T23:28 Non-blocking #3; main compare.rs:376 still `Err(_) => budget.decoded(limit),` with no per-document dedupe; compare.rs has not changed since #159; tracker search for CMap/ToUnicode finds nothing; TEAM-97 covers only notes #1 and #2 of #141 (concurrency cap and background pass).

