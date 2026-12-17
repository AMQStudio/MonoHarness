import "@assistant-ui/react-markdown/styles/dot.css";
import "katex/dist/katex.min.css";
import {
  MarkdownTextPrimitive,
  memoizeMarkdownComponents,
  useIsMarkdownCodeBlock,
  type CodeHeaderProps,
} from "@assistant-ui/react-markdown";
import { Check, Copy } from "lucide-react";
import { Children, Component, isValidElement, memo, type FC, type ReactNode } from "react";
import type { TextMessagePartProps } from "@assistant-ui/react";
import remarkGfm from "remark-gfm";
import remarkMath from "remark-math";
import rehypeKatex from "rehype-katex";
import { useCopyToClipboard } from "../../lib/useCopyToClipboard";
import { cn } from "../../lib/utils";
import { InlineDiagram } from "../InlineDiagram";

/** Error boundary preventing malformed markdown or streaming syntax from crashing chat/previews. */
export class MarkdownErrorBoundary extends Component<
  { fallback: string; children: ReactNode },
  { hasError: boolean }
> {
  state = { hasError: false };

  static getDerivedStateFromError(): { hasError: boolean } {
    return { hasError: true };
  }

  componentDidUpdate(prevProps: { fallback: string }) {
    if (this.state.hasError && prevProps.fallback !== this.props.fallback) {
      this.setState({ hasError: false });
    }
  }

  render() {
    if (this.state.hasError) {
      return (
        <pre className="whitespace-pre-wrap break-words font-sans text-sm leading-relaxed text-fg">
          {this.props.fallback}
        </pre>
      );
    }
    return this.props.children;
  }
}

export function isSafeHref(href: string | undefined): boolean {
  if (!href) return false;
  const trimmed = href.trim().toLowerCase();
  if (trimmed.startsWith("javascript:") || trimmed.startsWith("vbscript:") || trimmed.startsWith("data:")) {
    return false;
  }
  return true;
}

function hasBlockChild(children: ReactNode): boolean {
  return Children.toArray(children).some((child) => {
    if (!isValidElement(child)) return false;
    const t = child.type;
    if (typeof t === "string") {
      return t === "div" || t === "pre" || t === "table" || t === "blockquote" || t === "ul" || t === "ol";
    }
    return t === InlineDiagram;
  });
}

export const sharedMarkdownElements = {
  p({ children }: { children?: ReactNode }) {
    if (hasBlockChild(children)) {
      return <div className="my-[13px] first:mt-0 last:mb-0">{children}</div>;
    }
    return <p>{children}</p>;
  },
  a({ href, children }: { href?: string; children?: ReactNode }) {
    if (!isSafeHref(href)) {
      return <span className="underline decoration-silver">{children}</span>;
    }
    return (
      <a href={href} target="_blank" rel="noopener noreferrer">
        {children}
      </a>
    );
  },
  table({ children }: { children?: ReactNode }) {
    return (
      <div className="my-3 overflow-x-auto">
        <table>{children}</table>
      </div>
    );
  },
};

/**
 * MarkdownTextPrimitive + memoized components + code header with copy.
 * The "Open as artifact" action lives with the message actions in ChatCanvas.tsx.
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
  ...sharedMarkdownElements,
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
  const rawFallback = typeof (props as { text?: unknown }).text === "string" ? (props as { text: string }).text : "";
  return (
    <div className="md">
      <MarkdownErrorBoundary fallback={rawFallback}>
        <MarkdownTextPrimitive
          remarkPlugins={[remarkGfm, remarkMath]}
          rehypePlugins={[rehypeKatex]}
          components={defaultComponents}
          componentsByLanguage={componentsByLanguage}
          {...props}
        />
      </MarkdownErrorBoundary>
    </div>
  );
};

export const MarkdownText = memo(MarkdownTextImpl);
