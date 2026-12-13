#!/bin/bash
# Converts thousands of samples and validates them against Atlassian's own schema.
w=~/Projects/team-hub-jira-adf; cp /private/tmp/claude-501/-Users-bartlomiejzimny-Projects-team-hub/e5abb22c-8acb-4cfb-891b-1d9819da0c91/scratchpad/delegate/dump.rs $w/modules/jira/tests/dump.rs; trap 'rm -f '$w'/modules/jira/tests/dump.rs' EXIT
cd $w && DUMP=/private/tmp/claude-501/-Users-bartlomiejzimny-Projects-team-hub/e5abb22c-8acb-4cfb-891b-1d9819da0c91/scratchpad/adfschema/dump.jsonl cargo test -p hub-mod-jira --test dump 2>&1 | grep -E '^error|test result|panicked' -A5
cd /private/tmp/claude-501/-Users-bartlomiejzimny-Projects-team-hub/e5abb22c-8acb-4cfb-891b-1d9819da0c91/scratchpad/ajv && node check.cjs /private/tmp/claude-501/-Users-bartlomiejzimny-Projects-team-hub/e5abb22c-8acb-4cfb-891b-1d9819da0c91/scratchpad/adfschema/full.json /private/tmp/claude-501/-Users-bartlomiejzimny-Projects-team-hub/e5abb22c-8acb-4cfb-891b-1d9819da0c91/scratchpad/adfschema/dump.jsonl
