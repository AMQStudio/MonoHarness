# Design

## Flow

1. Boot link → name and password.
2. Connect a model. Detected options come first as whole-row buttons; otherwise provider buttons and one key field.
3. The button reads **Connecting…** while the test runs. Success opens an empty chat with the cursor in the composer.

With a detected key or local model: account, one click, first message.

## Decisions

- **The server tests, not the browser.** The key goes to the server once and never comes back.
- **A completion is part of the test.** A model listing alone accepts keys with no credit or no model access.
- **Model choice** uses preset data (`recommended_models`, in order), else the first listed model that completes the test. No name guessing in code.
- **Loopback probing** covers only presets flagged `local`, one request each, 500 ms limit, and only while no model is usable.
- **Typed reasons**: `key_rejected`, `no_credit`, `unreachable`, `no_models`, `timeout`. The UI owns the wording in both languages.
- **Skip** stays. The chat then shows a connect card instead of an error after the first message.

## Risks

- The test spends a few tokens. It is limited to one completion with a 16-token cap.
