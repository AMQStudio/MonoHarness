import { motion } from "motion/react";
import { Loader2, Lock } from "lucide-react";
import { useState, type FormEvent } from "react";
import { DICTS } from "../i18n";
import { useStore } from "../store";
import { BrandLockup } from "./Brand";
import { Button } from "./ui/button";
import { Input } from "./ui/input";

function useT() {
  return DICTS[useStore((s) => s.resolvedLocale)];
}

/** Maps a server auth error code to a localized, actionable user message. */
export function authErrorMessage(
  code: string | null,
  t: (typeof DICTS)[keyof typeof DICTS],
  isRegister: boolean,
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
      return isRegister ? t.authFailed : t.invalidCredentials;
  }
}

/**
 * Built-in local owner auth gate. First visit (`!registered`) shows the
 * calm Create Owner Account screen; returning visits show Sign In.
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
  const [confirm, setConfirm] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const isRegister = !auth?.registered;

  async function submit(e: FormEvent) {
    e.preventDefault();
    if (busy) return;
    setError(null);
    if (isRegister) {
      if (password.length < 8) return setError(t.passwordMin);
      if (password !== confirm) return setError(t.passwordMismatch);
    }
    setBusy(true);
    try {
      const ok = isRegister ? await register(username.trim(), password) : await login(username.trim(), password);
      if (!ok) {
        const errCode = useStore.getState().authError;
        setError(authErrorMessage(errCode, t, isRegister));
      } else {
        onAuthenticated?.();
      }
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="flex min-h-full items-center justify-center bg-canvas p-4" data-testid="auth-gate">
      <motion.div
        initial={{ opacity: 0, y: 18, scale: 0.985 }}
        animate={{ opacity: 1, y: 0, scale: 1 }}
        transition={{ type: "spring", stiffness: 240, damping: 28 }}
        className="w-full max-w-sm rounded-2xl border border-border bg-surface p-7 shadow-xl"
      >
        <div className="mb-6 flex flex-col items-center text-center">
          {/* Official lockup only — no duplicate wordmark text. */}
          <BrandLockup width={180} />
          <h1 className="mt-5 flex items-center gap-2 text-lg font-semibold text-fg">
            <Lock className="size-4 text-mutedfg" aria-hidden="true" />
            {isRegister ? t.createOwnerAccount : t.signIn}
          </h1>
          <p className="mt-1.5 text-sm leading-relaxed text-mutedfg">
            {isRegister ? t.createOwnerSubtitle : t.signInSubtitle}
          </p>
        </div>

        <form onSubmit={(e) => void submit(e)} className="space-y-4" noValidate>
          <label className="block space-y-1.5">
            <span className="text-sm font-medium text-fg">{t.username}</span>
            <Input
              id="auth-username"
              name="username"
              value={username}
              onChange={(e) => setUsername(e.target.value)}
              autoComplete="username"
              autoFocus
              required
              data-testid="auth-username"
            />
          </label>
          <label className="block space-y-1.5">
            <span className="text-sm font-medium text-fg">{t.password}</span>
            <Input
              id="auth-password"
              name="password"
              type="password"
              value={password}
              onChange={(e) => setPassword(e.target.value)}
              autoComplete={isRegister ? "new-password" : "current-password"}
              required
              minLength={isRegister ? 8 : undefined}
              aria-describedby={isRegister ? "auth-password-hint" : undefined}
              data-testid="auth-password"
            />
            {isRegister ? (
              <span id="auth-password-hint" className="block text-xs text-mutedfg">{t.passwordMin}</span>
            ) : null}
          </label>
          {isRegister ? (
            <label className="block space-y-1.5">
              <span className="text-sm font-medium text-fg">{t.confirmPassword}</span>
              <Input
                id="auth-confirm"
                name="confirm-password"
                type="password"
                value={confirm}
                onChange={(e) => setConfirm(e.target.value)}
                autoComplete="new-password"
                required
                data-testid="auth-confirm"
              />
            </label>
          ) : null}
          {error ? (
            <p role="alert" className="rounded-lg border border-err/40 bg-err/10 px-3 py-2 text-sm text-err">
              {error}
            </p>
          ) : null}
          <Button type="submit" className="w-full" disabled={busy || !username.trim() || password.length === 0} data-testid="auth-submit">
            {busy ? <Loader2 className="size-4 animate-spin" aria-hidden="true" /> : null}
            {isRegister ? t.createOwnerAccount : t.signIn}
          </Button>
        </form>
      </motion.div>
    </div>
  );
}
