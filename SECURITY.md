# Security Policy

Security is a core part of **MonoHarness** — especially because an autonomous agent can hold persistent memory, operate inside group chats, and invoke real tools through plugins.

If you discover a security vulnerability, please report it responsibly so we can investigate and ship a fix before public disclosure.

## Supported Versions

Security fixes are provided for the latest release and the `main` branch:

| Version | Supported |
| --- | --- |
| Latest release / `main` | Yes |
| Older releases | No (please upgrade via `mono update`) |

## Reporting a Vulnerability

**Please do not open a public GitHub issue for security vulnerabilities.**

Send a private report to:

- **Email:** [contact@amqs.net](mailto:contact@amqs.net)
- **Subject line:** `[Security] MonoHarness — <short summary>`

### What to Include

To help us reproduce and fix the issue quickly, please include as much of the following as you can:

- A clear description of the vulnerability and its potential impact
- Affected component(s) (for example: `gateway`, `valve`, `reason`, `store`, `tui`, `cli`, installer/updater, or a specific Waist-2 plugin)
- The MonoHarness version or commit SHA where you observed the issue
- Step-by-step reproduction instructions, minimal config, or a proof of concept (PoC)
- Any suggested mitigation or patch, if you have one

### What to Expect

- **Acknowledgement:** We aim to acknowledge receipt of your report within **72 hours**.
- **Triage & Updates:** We will validate the report, assess severity, and keep you updated on progress toward a fix.
- **Coordinated Disclosure:** Once a fix is released, we will coordinate public disclosure and credit you in the release notes / advisory if you wish to be credited.

## Scope

### In Scope

We especially welcome reports involving:

- **Authorization & Valve bypasses:** Bypassing Valve policy enforcement, approval gates, or RBAC role checks
- **Audience & memory isolation leaks:** Cross-user or group-chat data leakage across visible scopes or private conversations
- **Secret exposure:** Credentials from `secrets.toml` or environment variables leaking into model prompts, memory store, logs, TUI output, or outgoing plugin payloads
- **Plugin & Waist-2 boundary issues:** Unauthorized capability escalation, path traversal, or unintended command execution in built-in plugins
- **Prompt-injection privilege escalation:** Untrusted external content causing unauthorized actions without required permissions or approvals
- **Release & updater integrity:** Vulnerabilities in `mono update`, `scripts/install.sh`, or `scripts/install.ps1`

### Out of Scope

- Vulnerabilities or model behavior issues inside third-party LLM providers or external APIs
- Issues resulting solely from intentional user misconfiguration (for example, manually granting overly broad permissions, disabling safety controls, or placing secrets in unencrypted public files)
- Denial-of-service or rate-limit exhaustion against third-party services
- Automated scanner output without a concrete, reproducible impact

## Safe Harbor

We support good-faith security research. If you make a good-faith effort to avoid privacy violations, data destruction, and service disruption, and report findings promptly to [contact@amqs.net](mailto:contact@amqs.net) before public disclosure, we will not pursue legal action against you for your research on this project.
