import { Eye, EyeOff, Loader2 } from "lucide-react";
import { useState, type FormEvent } from "react";
import { DICTS } from "../i18n";
import { useStore } from "../store";
import { SetupPage } from "./SetupPage";
import { Button } from "./ui/button";
import { Input } from "./ui/field";
import { Reveal } from "./ui/stay";

function useT() {
  return DICTS[useStore((s) => s.resolvedLocale)];
}

/** Maps a server auth error code to a localized, actionable user message. */
export function authErrorMessage(
  code: string | null,
  t: (typeof DICTS)[keyof typeof DICTS],
): string {
  switch (code) {
    case "boot_link_required":
      return t.authBootLinkRequired;
    case "invalid_credentials":
      return t.invalidCredentials;
    case "rate_limited":
      return t.authRateLimited;
    case "already_registered":
      return t.authAlreadyRegistered;
    case "invalid_username":
    case "missing_username":
      return t.authInvalidUsername;
    case "invalid_password":
    case "missing_password":
      return t.passwordMin;
    case "hosted_mode":
      return t.authHostedMode;
    default:
      return t.authFailed.replace("{reason}", code ?? "?");
  }
}

/**
 * Built-in local owner auth gate. A first visit creates the owner account, but only in a
 * browser that came through the link in the terminal; other browsers are told to open it.
 * Returning visits sign in.
 * Wired to GET /api/auth/state + POST /api/auth/{register,login,logout}
 * through the injected MonoApiClient (store actions own the calls).
 */
export function AuthGate({ onAuthenticated }: { onAuthenticated?: () => void }) {
  const t = useT();
  const auth = useStore((s) => s.auth);
  const login = useStore((s) => s.login);
  const register = useStore((s) => s.register);
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [visible, setVisible] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const isRegister = !auth?.registered;

  async function submit(e: FormEvent) {
    e.preventDefault();
    if (busy) return;
    if (isRegister && password.length < 8) return setError(t.passwordMin);
    setBusy(true);
    try {
      const ok = isRegister ? await register(username.trim(), password) : await login(username.trim(), password);
      if (!ok) {
        const errCode = useStore.getState().authError;
        setError(authErrorMessage(errCode, t));
      } else {
        setError(null);
        onAuthenticated?.();
      }
    } finally {
      setBusy(false);
    }
  }

  if (isRegister && auth?.can_register === false) {
    return (
      <SetupPage title={t.authLinkTitle} lead={t.authLinkBody} testId="auth-gate">
        <p className="text-xs leading-[18px] text-mutedfg">{t.authLinkHint}</p>
      </SetupPage>
    );
  }

  return (
    <SetupPage
      title={isRegister ? t.createOwnerAccount : t.signIn}
      lead={isRegister ? t.createOwnerSubtitle : t.signInSubtitle}
      testId="auth-gate"
    >
      <form onSubmit={(e) => void submit(e)} className="space-y-4" noValidate>
        <label className="grid gap-1.5">
          <span className="font-medium">{t.username}</span>
          <Input
            name="username"
            value={username}
            onChange={(e) => setUsername(e.target.value)}
            autoComplete="username"
            autoCapitalize="none"
            spellCheck={false}
            autoFocus
            required
           
            data-testid="auth-username"
          />
        </label>
        <div className="space-y-1.5">
          <label htmlFor="auth-password" className="block font-medium">{t.password}</label>
          <div className="relative">
            <Input
              id="auth-password"
              name="password"
              type={visible ? "text" : "password"}
              value={password}
              onChange={(e) => setPassword(e.target.value)}
              autoComplete={isRegister ? "new-password" : "current-password"}
              required
              minLength={isRegister ? 8 : undefined}
              aria-describedby={isRegister ? "auth-password-hint" : undefined}
              className="pr-11"
              data-testid="auth-password"
            />
            <Button
              variant="ghost"
              size="icon"
              className="absolute! top-1 right-1"
              aria-label={visible ? t.hidePassword : t.showPassword}
              title={visible ? t.hidePassword : t.showPassword}
              onClick={() => setVisible((v) => !v)}
            >
              {visible ? <EyeOff aria-hidden="true" /> : <Eye aria-hidden="true" />}
            </Button>
          </div>
          {isRegister ? (
            <span id="auth-password-hint" className="block text-xs leading-[18px] text-mutedfg">{t.passwordMin}</span>
          ) : null}
        </div>
        <Button
          type="submit"
          className="px-4"
          disabled={busy || !username.trim() || password.length === 0}
          data-testid="auth-submit"
        >
          {busy ? <Loader2 className="animate-spin" aria-hidden="true" /> : null}
          {isRegister ? t.createOwnerAccount : t.signIn}
        </Button>
        {/* Below the button, so that it stays under the pointer when a message comes or goes. */}
        <Reveal>{error ? <p role="alert" className="text-xs leading-[18px] text-err">{error}</p> : null}</Reveal>
      </form>
    </SetupPage>
  );
}
