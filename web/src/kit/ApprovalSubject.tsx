import type { Approval } from "../api/types";
import { useT } from "./useT";

/** The exact action an approval would run: never shortened, never the model's description of it. */
export function ApprovalSubject({ approval }: { approval: Approval }) {
  const t = useT();
  const request = approval.request;
  if (!request) return <p role="alert" className="text-xs text-err">{t.approvalNotDisplayable}</p>;
  const args = request.arguments;
  const hasMore = typeof args === "object" && args !== null && Object.keys(args).length > 1;
  const shown = [request.subject, request.subject === undefined || hasMore ? JSON.stringify(args, null, 2) : undefined];
  return (
    <div className="min-w-0 space-y-1" data-testid="approval-subject">
      <p className="text-xs font-semibold text-fg">{request.label}</p>
      {shown.filter((text) => text !== undefined).map((text) => (
        <pre key={text} className="thin-scroll max-h-44 overflow-auto whitespace-pre-wrap break-all rounded-lg border border-border bg-surface p-2 font-mono text-xs text-fg">{text}</pre>
      ))}
    </div>
  );
}
