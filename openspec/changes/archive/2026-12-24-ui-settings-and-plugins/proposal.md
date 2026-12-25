# Change: Settings people can finish

## Why

- Models and accounts are two pages that must be used together. Plugins exist twice, as a settings tab and as a separate page with other tabs.
- A scope switch ("All assistants" or one assistant) silently changes which pages exist.
- Pages expose internals: a matrix of `memory.read`, `tools.execute` and similar ids, "chain brake", `openai_chat`, `models.toml`, embeddings counts, TOML editing.
- The notifications switch shows on while the text beside it says the browser refused permission.
- `ScopedSettings.tsx` is 2,198 lines and holds seven pages, a TOML parser and a QR renderer.

## What Changes

- **Six sections**: General, Models, Assistants, Permissions, Plugins, Advanced. No scope switch; what belongs to one assistant is on that assistant's page.
- **Models** joins the default model, thinking and connected accounts. An account row shows its true state from the last real use and one action that fixes it. Connecting reuses the tested connect step from `ui-onboarding`.
- **Permissions** states behaviour in sentences and lists people and what each may do by capability `label`.
- **Plugins** is one page: installed, available, and each plugin's own page with settings, access and pairing. Tool servers and skills are tabs there.
- **Advanced** holds the searchable list of every setting from the schema, usage, health, activity and exact rules.
- Switches save at once and roll back with a message on failure; forms with several fields save together. No page mixes both.
- In managed mode, Models hides accounts and Advanced is absent.

**BREAKING**: `SettingsTab` ids change to `general`, `models`, `assistants`, `permissions`, `plugins`, `advanced`. Kit exports `ScopedSettings`, `PluginsDirectoryPage`, `RuntimeHub`, `RbacMatrix`, `LightbulbGuide`, `GLOBAL_SETTINGS_TABS` and `BOT_SETTINGS_TABS` are replaced by `Settings` and `SETTINGS_SECTIONS`.

## Impact

- Deleted: `ScopedSettings.tsx` (2,198), `PluginsDirectoryPage.tsx` (997), `settings/RuntimeHub.tsx` (658), `settings/RbacMatrix.tsx` (242), `settings/Lightbulb.tsx` (19). Kept: `SchemaForm`, `TimezonePicker`, `ProviderBrand` with fewer variants.
- Expected size: about −4,100 +2,000 lines, one file per section, none above 400 lines.
- MonoSaaS imports `ScopedSettings` and passes `visibleSettingsTabs`; both change in the same kit bump.
