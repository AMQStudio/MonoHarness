# Design

## What may change

| May change | Never |
|---|---|
| Body of a `SKILL.md`, its one-line description | permissions, Guardrails, privacy rules, approvals |
| Learned procedures and lessons (strategy hints) | identity, system instructions, kernel code, plugins |
| | the check, its cases, its thresholds, this feature's settings |

The candidate writer returns text only. It has no tools. The runtime writes the file, and only in the skill version
folder. A skill cannot grant anything: a tool it mentions is still judged by Guardrails.

## Where it lives

The gateway never learns (architecture invariant). So outcomes, cases, the adoption rule, the active version and rollback
are events and decisions of the core's sleep and consolidation part. The gateway keeps the files, runs the isolated
replay when asked, and shows the result. Replaying the log gives the same active versions.

## 1. Outcomes

When a turn ends, each skill read (`skill.read` receipt) and each procedure or lesson that was in the prompt and named in
`used_ids` gets one outcome:

- bad: the turn failed, the turn ended with an unresolved failure (`loop-behaviour`), or the owner marked the answer as bad;
- good: the turn completed with at least one successful action or the owner marked it as good;
- none: stopped by the owner, or nothing to judge.

This calls the existing `link_action_to_procedure` and `monitor_procedure_outcome`. Skills get the same counters.

## 2. Cases

A case is a frozen example: the user's request, the tool results of that time, and checks. Cases are made from good turns
that used the skill, and from bad turns after the owner corrected them. Checks are simple and mechanical: a tool was
called with a certain argument, a tool was not called, the report has a field, a file has certain content. Every second
case is **held back**: the candidate writer never sees it or its result.

Turns that contain untrusted text never become cases or input for a candidate. Cases carry their audience; hard forget
removes them. At least 6 cases (3 of them held back) are needed; with fewer, nothing is proposed.

## 3. Candidate

During sleep, for the skill with the worst recent record, at most one per night. Input: present text, the visible cases,
what failed. Rules checked before any model run: valid file, at most 20% longer, no change of name, no new link or
command that does not appear in the source events.

## 4. Check

For each case the runtime runs the normal loop in a temporary core whose tools answer only from the recorded results. A
call without a recording gets "not available in this check". No real tool, network or person is reachable.

Old and new version run on the same cases with the same model, twice each. Adopt only if:

- held-back cases: the new version passes more than the old one, or passes the same number with visible cases improved;
- no case that the old version passed both times fails with the new one;
- average tokens are at most 10% higher.

This is the comparison GEPA makes on a separate validation set. With so few cases it shows "not worse, probably better",
not proof. That is why step 5 exists.

## 5. Adoption and rollback

Versions are files: `skills/.versions/<slug>/<n>.md` with a record of source, cases, scores and time. The original file is
never edited; an adopted version stands in front of it. If the owner edits the original or a plugin updates it, the
adopted version is withdrawn.

A new version is on trial for its next 10 judged uses. The existing monitor compares it with the previous version's
record and retires it when it is worse. Rollback is one pointer change and is also what the Undo button does.

## 6. Visible

Settings → Skills shows for each skill: version, why it changed, differences, check result, uses since then, Undo, Lock. Each
adoption and rollback is one line in the activity log. Texts in EN and ID.

## Cost

At most 24 model calls for 6 cases plus one for the candidate, only within the sleep cycle's daily limit, using the soul's
model (a different one would test something else). If the limit is reached, the check stops and nothing is adopted.

## Left out

Changing code, prompts of the kernel or the check; keeping a population of variants; sharing learned skills between
installations; a model as judge.
