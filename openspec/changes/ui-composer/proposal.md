# Change: A composer that explains itself

## Why

- Three unlabelled words sit under the box ("Auto", "Medium", "Request"). Nothing says they are a model, a thinking level and a permission mode.
- The model menu says "No models yet. Add aliases to the model registry" while a model is selected in the same menu.
- The thinking menu offers seven levels for a model that declares none, and its last entry is cut off.
- The permission menu offers "YOLO".
- From the top of the page a keyboard user passes more than 34 stops before reaching the message field.

## What Changes

- **One box**: text on top; add, permission, model, dictate and send below. Nothing outside the box.
- **Permission** is written out: "Asks before changes", "Asks for risky steps", "Doesn't ask". On phones the short form keeps words, not only an icon.
- **Model and thinking share one popover.** The button shows the model, plus the thinking level only when it differs from the default. Thinking offers only the levels the model declares and is absent when it declares none.
- **Queue while working**: Enter queues one or more messages above the box, each removable. **Send now** stops the current turn and sends. Stop keeps its place in the send button.
- A plan, queued messages and an approval request attach to the top edge of the box, in that order.
- Focus starts in the message field, and a skip link leads to it.

**BREAKING**: `ApprovalPreset` value `yolo` becomes `never_ask`; `strict` moves to Settings, Advanced.

## Impact

- `ComposerInputArea.tsx` (553) and `ComposerSelects.tsx` (193) become `Composer.tsx` and `ModelPopover.tsx`; `approvalMode.ts` keeps its mapping to valve keys.
- Expected size: about −750 +520 lines.
- `composer_actions` contributions keep their place in the add menu. MonoSaaS imports none of these files directly.
