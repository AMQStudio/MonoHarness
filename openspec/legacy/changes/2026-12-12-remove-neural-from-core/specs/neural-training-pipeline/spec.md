# Spec Delta

## ADDED Requirements

### Requirement: Training Pipeline Location And Status

The neural training pipeline (`training/`: Python training code, artifacts,
reports) no longer lives inside the MonoHarness repository. It is archived
frozen at `~/Projects/MonoArchive/MonoHarness-training-2026-12-12`, outside
the product repo, and is not built or tested by product CI. Product code
must not reference in-repo `training/` paths; the embedder sidecar python
resolution uses `MONOHARNESS_ADAPTER_PYTHON` or `lab/adapters/.venv` only.

**Reason**: Owner directive to keep the product repo clean; the training
tree is a research archive (27 MB tracked artifacts + local venv), while
its hypotheses are retired from core by the `remove-neural-from-core`
change. Historical eval-log documents may still mention the old in-repo
paths as history.

**Migration**: Directory moved intact (including `.venv` and untracked
freeze notes). Revival is by moving it back or running experiments in the
archive and re-entering via a new OpenSpec change with Lab evidence.

#### Scenario: Product tree has no training directory

- **WHEN** the MonoHarness tree is inspected after archival
- **THEN** no `training/` directory exists and no product code resolves a
  python interpreter or model artifact from it

#### Scenario: Archived tree remains usable as research archive

- **WHEN** the archive directory is inspected
- **THEN** training code, artifacts, reports, and venv are present and
  runnable in place without restoring them into the product repo
