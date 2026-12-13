#!/bin/bash
# usage: prod-backup.sh <name>  -> linux-desktop ~/team-hub-backups/<name>.db
set -o pipefail
N="$1"; [ -n "$N" ] || exit 2
B64=/Users/bartlomiejzimny/Projects/team-hub/.claude/handoffs/briefs-2026-12-09/sqlite3.b64
cd /Users/bartlomiejzimny/Projects/team-hub
timeout 120 railway ssh -s team-hub -- sh -c 'base64 -d > /tmp/sqlite3 && chmod +x /tmp/sqlite3 && rm -f /data/backup-tmp.db && /tmp/sqlite3 /data/team-hub.db "VACUUM INTO '"'"'/data/backup-tmp.db'"'"'" && /tmp/sqlite3 /data/backup-tmp.db "PRAGMA integrity_check;"' < $B64 2>&1 | grep -v "^Using SSH" | tail -1 \
&& timeout 600 railway ssh -s team-hub -- sh -c 'base64 -w0 /data/backup-tmp.db; echo' 2>/dev/null | grep -v '^Using SSH' | ssh linux-desktop "base64 -d > ~/team-hub-backups/$N.db && chmod 600 ~/team-hub-backups/*.db && ~/sqlite-build/sqlite3 ~/team-hub-backups/$N.db 'PRAGMA integrity_check;' && stat -c %s ~/team-hub-backups/$N.db"
R=$?
timeout 60 railway ssh -s team-hub -- sh -c 'rm -f /data/backup-tmp.db /tmp/sqlite3' >/dev/null 2>&1; echo cleaned-remote
exit $R
