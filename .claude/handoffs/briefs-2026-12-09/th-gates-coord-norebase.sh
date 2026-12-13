#!/bin/bash
# Coordinator's gates script (do not overwrite). usage: th-gates-coord.sh <slug>
set -euo pipefail
SLUG="$1"
[ -n "$SLUG" ] || { echo "no slug"; exit 2; }
WT="/Users/bartlomiejzimny/Projects/team-hub/.claude/worktrees/$SLUG"
[ -d "$WT/crates" ] || { echo "no worktree $WT"; exit 2; }
cd "$WT"
git merge-base --is-ancestor origin/main HEAD || { echo "branch does not contain origin/main"; exit 3; }
# no rebase: branch already contains origin/main
git log --oneline -1
rsync -az --delete --exclude target --exclude node_modules --exclude .git --exclude web/dist "$WT/" "linux-desktop:/home/zimny/team-hub-$SLUG-build/"
ssh linux-desktop "SLUG=$SLUG bash -s" <<'REMOTE'
D=/home/zimny/team-hub-$SLUG-build
docker run --rm -v $D:/d alpine chown -R $(id -u):$(id -g) /d >/dev/null 2>&1 || true
find $D \( -name "*.rs" -o -name Cargo.toml -o -name Cargo.lock \) -exec touch {} +
docker run --rm -v $D:/src -v th-target-$SLUG:/target -v th-cargo-registry:/usr/local/cargo/registry -v /opt/fleet-tools/node:/opt/node:ro -e PATH=/opt/node/bin:/usr/local/cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin -e CARGO_TARGET_DIR=/target -e CARGO_PROFILE_DEV_DEBUG=0 -e CARGO_PROFILE_TEST_DEBUG=0 -w /src rust:1-bookworm cargo test --workspace --all-features --no-fail-fast > $D.log 2>&1 && R=0 || R=$?
cd $D/web && export PATH=/opt/fleet-tools/node/bin:$PATH && (npm ci --silent >/dev/null 2>&1; npm run typecheck && npm run build && npm test) > $D.web.log 2>&1 && W=0 || W=$?
K=0; if [ -d $D/apps/desktop/ui ]; then cd $D/apps/desktop/ui && (npm ci --silent >/dev/null 2>&1; npm run typecheck) > $D.desk.log 2>&1 || K=$?; fi
grep -E "^test result" $D.log | awk '{p+=$4; f+=$6} END {print "rust passed",p,"failed",f}'
grep -E "^test .*FAILED|^error(\[|:)" $D.log | head -5
grep -E "(tests|pass|fail) [0-9]+" $D.web.log | tail -3
echo RUST_EXIT=$R WEB_EXIT=$W DESKTOP_TYPECHECK=$K
[ $R = 0 ] && [ $W = 0 ] && [ $K = 0 ]
REMOTE
echo GATES_OK
