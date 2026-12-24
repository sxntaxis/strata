---
id: CLI-ENTRY-001
kind: work
state: candidate
authority: working
created: 2026-12-23
updated: 2026-12-23
summary: "Headless ledger listing and correction commands, so an agent can keep time records in plain language without opening the TUI or touching the database."
---

# CLI-ENTRY-001 — ledger correction from the command line

## Request

The product owner asked for a skill that records hours in Strata from plain Spanish, built only on Strata commands, with the smallest missing command set added.

## Facts found

- `start`, `stop`, `status`, `report`, `export`, and `layer add` already worked without the TUI. Adding, correcting, and deleting completed entries existed only inside the TUI ledger.
- `start` failed once the running idle span passed the seven-day unattended limit, and `stop` could not clear it because idle cannot be stopped. A week without tracking locked the CLI.
- Correction identities embedded their predecessor (unbounded growth with repeated corrections) and were derived only from start and layer, so re-adding at the old start of a moved entry hit the unique constraint.

## Change

- `strata layer list` and `strata entry list|add|edit|delete`.
- All writes use the existing historical-correction transaction, headless or through the running TUI. Deleting reclassifies the entry to Idle.
- Unlike the TUI, the CLI never rewrites a neighbouring entry: it refuses instead of asking for confirmation.
- The seven-day limit no longer applies to idle in `start`.
- Correction identities are hashed and unique per operation.
- Skill: `.claude/skills/strata-horas/SKILL.md`.

## Open

- Owner review of the command names and of the refusal-only overlap policy.
