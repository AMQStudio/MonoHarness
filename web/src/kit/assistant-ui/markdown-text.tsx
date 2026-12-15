import "@assistant-ui/react-markdown/styles/dot.css";
import {
  MarkdownTextPrimitive,
  memoizeMarkdownComponents,
  useIsMarkdownCodeBlock,
  type CodeHeaderProps,
} from "@assistant-ui/react-markdown";
import { Check, Copy } from "lucide-react";
import { memo, type FC } from "react";
import type { TextMessagePartProps } from "@assistant-ui/react";
import remarkGfm from "remark-gfm";
import { useCopyToClipboard } from "@/lib/useCopyToClipboard";
import { cn } from "@/lib/utils";
import { InlineDiagram } from "../InlineDiagram";

/**
 * Ported (simplified) from MonoSaaS components/assistant-ui/elements/markdown-text.tsx:
 * same MarkdownTextPrimitive + memoized components + code header with copy.
 * The "Open as artifact" action lives with the message actions in Chat.tsx,
 * mirroring MonoSaaS MessageItem.
 */

const CodeHeader: FC<CodeHeaderProps> = ({ language, code }) => {
  const { isCopied, copyToClipboard } = useCopyToClipboard();
  return (
    <div className="mb-0 flex items-center justify-between rounded-t-lg bg-carbon px-3 py-1.5 text-[11px] text-paper/80 dark:border-b dark:border-border">
      <span className="font-mono">{language || "code"}</span>
      <button
        type="button"
        onClick={() => copyToClipboard(code)}
        className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-paper/80 transition-colors hover:bg-white/10 hover:text-paper"
        aria-label="Copy code"
      >
        {isCopied ? <Check className="size-3.5" /> : <Copy className="size-3.5" />}
        {isCopied ? "Copied" : "Copy"}
      </button>
    </div>
  );
};

const defaultComponents = memoizeMarkdownComponents({
  CodeHeader,
  pre({ children }: { children?: React.ReactNode }) {
    return <>{children}</>;
  },
  code({ className, children }: { className?: string; children?: React.ReactNode }) {
    const isBlock = useIsMarkdownCodeBlock();
    if (isBlock) {
      return (
        <pre className="overflow-x-auto rounded-b-lg bg-carbon p-4 font-mono text-[13px] leading-relaxed text-paper">
          <code className={className}>{children}</code>
        </pre>
      );
    }
    return (
      <code className={cn("rounded border border-border bg-surface2 px-1 py-0.5 font-mono text-[0.85em]")}>{children}</code>
    );
  },
});

const componentsByLanguage = {
  mermaid: {
    CodeHeader: () => null,
    SyntaxHighlighter: ({ code }: { code: string }) => <InlineDiagram kind="mermaid" code={code} />,
  },
  html: {
    CodeHeader: () => null,
    SyntaxHighlighter: ({ code }: { code: string }) => <InlineDiagram kind="html" code={code} />,
  },
  htm: {
    CodeHeader: () => null,
    SyntaxHighlighter: ({ code }: { code: string }) => <InlineDiagram kind="html" code={code} />,
  },
};

type MarkdownTextProps = Partial<TextMessagePartProps>;

const MarkdownTextImpl: FC<MarkdownTextProps> = (props) => {
  return (
    <div className="md">
      <MarkdownTextPrimitive
        remarkPlugins={[remarkGfm]}
        components={defaultComponents}
        componentsByLanguage={componentsByLanguage}
        {...props}
      />
    </div>
  );
};

export const MarkdownText = memo(MarkdownTextImpl);
