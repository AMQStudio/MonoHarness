# Design

## Anatomy

    [user message]
    narration, as normal prose
    Read 3 files, 1 search >              finished segment, muted
    ~ Writing src/dates.test.ts  12s      only while working
    answer
    2 files changed +18 −4   Review       only when files changed
    actions

## What a label may claim

A label is built only from the action kind, the manifest text, the subject argument, the exit code and counts. The shell never interprets a command or its output, so it says "Ran `npm test`" and "didn't work", never "2 tests failed". Meaning comes from the model's own prose.

| Kind | Running | Done |
|---|---|---|
| read | Reading {subject} | Read {subject} |
| write | Changing {subject} | Changed {subject} |
| exec | Running {subject} | Ran {subject} |
| other | Using {label} | Used {label} |

Segment summary: counts per kind, at most three parts, then "and more". A recovered failure adds "1 step didn't work" in muted text. Red is used only inside the opened step and for a turn that ended in failure.

## Approval

Title: "Mono wants to run a command", "…change a file", "…use {label}". Then the subject in a code block, wrapped and never cut; other arguments under **Show everything**. The model's sentence follows as `Mono says: "…"`. Buttons: **Allow once**, **Don't allow**. Neither is focused automatically and Enter in the composer never approves. Text sent from the composer while a request is open denies it and passes the text on as the reason.

If the subject is missing, the full arguments are shown instead. A request that cannot be displayed cannot be allowed.

## Failures

| Cause | Title | Main action |
|---|---|---|
| no usable model | Connect a model to start | Connect |
| key rejected | {provider} no longer accepts your key | Update key |
| no credit | Your {provider} account has no credit left | Change model |
| limit reached | {provider} is limiting requests | Try again, with the reset time when known |
| timeout, dropped, 5xx | {provider} stopped answering | Continue |
| withheld by a rule | Mono held this reply back | Edit message |
| unknown | Something went wrong | Try again |

Details show the code and provider text, with a copy button.

## Risks

- Draft streaming for every model raises preview traffic; the existing bounded queue applies.
- Third-party manifests without `activity` get kind sentences, which stay correct but less specific.
