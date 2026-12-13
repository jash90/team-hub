# TEAM-91: one organization's long server agent run does not hold up the others (one PR)

Read TEAM-91. The server worker is one thread taking one run at a time, oldest first (modules/agents/src/worker.rs
~503-525); keys and the monthly cap are per organization (~53-100).

## USER DECISION (settled)
- Fair round-robin across organizations: the next run is taken from the organization served least recently among those
  with queued runs (oldest run within an org).
- Up to 2 server runs in parallel per instance, at most 1 per organization. Make the instance limit a constant (or an
  operator env var with default 2 — document it); no org setting.
- Keep every existing guarantee: per-org key and cap checked before a run starts, cancellation, retries, run events
  order, graceful shutdown waiting for running runs.

## Tests (first)
- Two orgs, org A with 3 queued runs, org B with 1 queued later: B's run starts before A's second; with 2 slots A and B
  run at the same time, never two of A; cancel and cap still work; shutdown waits. Use the existing fake model.
