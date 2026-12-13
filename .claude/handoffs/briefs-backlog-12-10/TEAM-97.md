# TEAM-97: expected-result comparison child process hardening (one PR)
Read TEAM-97 and TEAM-92 (comment 9920; PR #159, 4e8fb06 added the `team-hub compare-files` child process for comparing
a scenario's downloaded result with the expected file). Do the four items of TEAM-97:
1. RLIMIT_CPU in the child so it cannot outlive a stopped server (also die with the parent: PR_SET_PDEATHSIG on Linux).
2. Spawn /proc/self/exe on Linux instead of current_exe() (fallback to current_exe elsewhere).
3. The background pass can block up to 20 x 60 s: bound total time per pass / process in smaller batches without
   holding locks; say what you chose.
4. Memory: find Railway's memory limit for the team-hub service (railway CLI `railway service`/variables or the docs;
   prod project ea6b3e42-723a-4f41-aff4-02cc064797ef, service team-hub) and cap concurrent comparisons so N x 2 GiB fits
   with headroom; make the cap a constant or env with a default; document.
Tests for each where testable (rlimit set, exe path choice, batch bound, concurrency cap).
