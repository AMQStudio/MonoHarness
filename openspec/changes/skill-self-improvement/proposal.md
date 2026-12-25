# Change: Skills improve themselves when a fixed test shows it

## Why

The parts of a learning loop exist, but the signal is not connected. Learned procedures reach the prompt, and
`monitor_procedure_outcome` can move them from trial to active or retired. It never gets a result, because
`procedure_links` is written only by `link_action_to_procedure`, which nobody calls. So a learned procedure can neither
prove itself nor be withdrawn. `SKILL.md` files have no versions and no test.

What research supports (details in the findings):

- **Shown to work:** improving prompts, playbooks and harness code when a fixed, measurable test decides (DGM, SICA, GEPA, ACE,
  Meta-Harness). This was done offline, on benchmarks, and often at high cost (DGM estimates USD 22,000 per run).
- **Not shown:** an agent in daily use that edits its own skills without measuring and becomes better. Hermes writes skills
  after turns, but its reviewer does not measure improvement.
- **Known danger:** the agent learns to please the test. DGM reports this, more often when the agent can see the checks.

So the test comes first, and the learner can neither see all of it nor change it.

## What Changes

1. Every use of a skill, procedure or lesson gets an outcome from recorded events.
2. While the soul sleeps, it may write **one** candidate version of a skill that does badly.
3. A fixed local check replays recorded cases with the old and the new version.
4. A candidate that is better, and worse nowhere, is adopted automatically. Real results then decide whether it stays;
   a worse one is rolled back.
5. The owner sees each step and can undo, lock a skill, or switch the feature off.

## Impact

- Specs: `harness-architecture`, `eval-gates`. Part 1 is useful alone and can be merged alone.
- Default: off for the first release, results visible; the owner switches it on.
- Depends on the sleep cycle and its existing daily cost limit.
