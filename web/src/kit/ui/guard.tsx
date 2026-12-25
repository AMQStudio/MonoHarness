import { Component, type ReactNode } from "react";
import { useT } from "../useT";
import { Button } from "./button";

interface GuardProps {
  /** Shown in place of a part that cannot be drawn. */
  fallback?: ReactNode;
  /** Another value draws the part again. */
  of?: string;
  children: ReactNode;
}

/** Keeps a part that cannot be drawn from taking the rest of the page with it. */
export class Guard extends Component<GuardProps, { failed: boolean }> {
  state = { failed: false };

  static getDerivedStateFromError() {
    return { failed: true };
  }

  componentDidUpdate(before: GuardProps) {
    if (this.state.failed && before.of !== this.props.of) this.setState({ failed: false });
  }

  render() {
    if (!this.state.failed) return this.props.children;
    return this.props.fallback ?? <Broken onRetry={() => this.setState({ failed: false })} />;
  }
}

function Broken({ onRetry }: { onRetry: () => void }) {
  const t = useT();
  return (
    <div role="alert" className="flex h-full min-w-0 flex-1 flex-col items-center justify-center gap-3 p-6 text-center text-sm text-fg2">
      <p>{t.partBroken}</p>
      <div className="flex gap-2">
        <Button variant="outline" size="sm" onClick={onRetry}>{t.tryAgain}</Button>
        <Button variant="ghost" size="sm" onClick={() => window.location.reload()}>{t.reloadPage}</Button>
      </div>
    </div>
  );
}
