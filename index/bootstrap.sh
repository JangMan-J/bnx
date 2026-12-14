#!/usr/bin/env bash
# One local pass. The queue lives on an independent data-only branch.
set -euo pipefail
code=$(cd "$(dirname "$0")" && pwd)
cd "${1:?path to queue checkout}"
[[ $(git branch --show-current) == automation/backfill ]]
total=$(wc -l < catalog.jsonl)
(( total > 0 ))
while :; do
    if [[ ! -f progress.json ]] || (( $(jq .cursor progress.json) < total )); then
        python3 -Bu "$code/grow.py" catalog.jsonl --initial --limit 3000 --seconds 300 --workers 4
    fi
    git add catalog.jsonl progress.json
    if ! git diff --cached --quiet; then
        git commit -qm "Backfill: $(jq .cursor progress.json)/$total repos"
    fi
    git push origin HEAD:refs/heads/automation/backfill
    if (( $(jq .cursor progress.json) >= total )); then break; fi
done
