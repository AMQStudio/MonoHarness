import { useEffect, useState } from "react";
import { useMonoApi } from "./MonoClientProvider";
import { useT } from "./useT";

/** Says that the file with the model accounts has a mistake, and which. Shows nothing while it is fine. */
export function ModelFileProblem() {
  const t = useT();
  const api = useMonoApi();
  const [problem, setProblem] = useState<string>();
  useEffect(() => {
    let current = true;
    api.getSetupStatus().then((status) => { if (current) setProblem(status.registry_error); }, () => undefined);
    return () => { current = false; };
  }, [api]);
  if (!problem) return null;
  return (
    <div role="alert" data-testid="model-file-problem" className="rounded-lg border border-border bg-surface px-4 py-3 text-sm">
      <p className="font-medium text-fg">{t.modelFileProblem}</p>
      <p className="mt-1 text-mutedfg">{t.modelFileProblemHelp}</p>
      <pre tabIndex={0} aria-label={t.modelFileProblem} className="thin-scroll mt-2 max-h-40 overflow-auto font-mono text-xs leading-5 whitespace-pre-wrap break-words text-fg2">{problem}</pre>
    </div>
  );
}
