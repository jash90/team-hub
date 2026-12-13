# TEAM-98: the runner's process-tree keeper does not core-dump and does not hold a copy of the core per turn (one PR)
Read TEAM-98 and TEAM-94 (#160, apps/desktop/core/src/process_tree.rs: a child-subreaper keeper forked from the core
wraps each helper). Fix both Pullfrog notes:
1. When the helper dies of SIGABRT/SIGSEGV, `exit_as` (~359-368) re-raises the signal and the keeper (a full fork of the
   core) core-dumps: set RLIMIT_CORE=0 in the keeper (and/or exit with 128+signal instead), keeping the reported exit
   status meaningful to the runner.
2. The keeper never execs (~16-18), so each running turn keeps a copy-on-write snapshot of the core: make the keeper
   exec a small mode of the runner binary (e.g. `hub-runner --keeper` / the desktop core binary with an env flag; spawn
   via /proc/self/exe on Linux) before doing its work. macOS path unchanged.
Keep TEAM-94's guarantees: the TEAM-41 Stop check stays green on Linux; tree kill and zombie reaping unchanged.
Tests: keeper started via exec (pid's exe / argv check), signal death reported without a core file, Stop suite green.
