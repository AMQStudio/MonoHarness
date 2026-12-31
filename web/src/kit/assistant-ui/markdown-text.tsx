import {
  MarkdownTextPrimitive,
  memoizeMarkdownComponents,
  useIsMarkdownCodeBlock,
  type CodeHeaderProps,
} from "@assistant-ui/react-markdown";
import { Check, Copy } from "lucide-react";
import { Children, Component, isValidElement, memo, type FC, type ReactNode } from "react";
import type { TextMessagePartProps } from "@assistant-ui/react";
import "katex/dist/katex.min.css";
import remarkGfm from "remark-gfm";
import remarkMath from "remark-math";
import rehypeKatex from "rehype-katex";
import { useCopyToClipboard } from "../../lib/useCopyToClipboard";
import { InlineDiagram } from "../InlineDiagram";
import { cn } from "../../lib/utils";
import { useT } from "../useT";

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

function isSafeHref(href: string | undefined): boolean {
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
      return <span className="underline decoration-borderstrong">{children}</span>;
    }
    return (
      <a href={href} target="_blank" rel="noopener noreferrer">
        {children}
      </a>
    );
  },
  table({ children }: { children?: ReactNode }) {
    return (
      <div className="my-3 max-w-full overflow-x-auto">
        <table>{children}</table>
      </div>
    );
  },
};

/**
 * MarkdownTextPrimitive + memoized components + code header with copy.
 * The "Open as artifact" action lives with the message actions in ChatCanvas.tsx.
 */

/** A block that holds words to copy, such as a message, and no code. */
const isWords = (language: string | undefined) => /^(?:markdown|md|text|txt|plain|plaintext)$/i.test(language ?? "");

const CodeHeader: FC<CodeHeaderProps> = ({ language, code }) => {
  const t = useT();
  const { isCopied, copyToClipboard } = useCopyToClipboard();
  return (
    <div className="mt-3 flex min-w-0 items-center justify-between gap-2 rounded-t-xl border-b border-border bg-surface2 py-1 pr-1.5 pl-4 text-2xs text-mutedfg">
      <span className={cn("min-w-0 truncate", language && !isWords(language) && "font-mono")}>{language && !isWords(language) ? language : t.textBlock}</span>
      <button
        type="button"
        onClick={() => copyToClipboard(code)}
        className="inline-flex items-center gap-1 rounded px-1.5 py-1 text-mutedfg transition-colors hover:bg-hover hover:text-fg"
        aria-label={language && !isWords(language) ? t.copyCode : t.copyText}
      >
        {isCopied ? <Check className="mono-swap size-3.5" /> : <Copy className="size-3.5" />}
        {isCopied ? t.copied : t.copy}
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
      const language = /language-(\S+)/.exec(className ?? "")?.[1];
      return (
        <pre tabIndex={0} className={cn("!mt-0 !rounded-t-none", (!language || isWords(language)) && "wrap-anywhere !whitespace-pre-wrap")}>
          <code className={cn(className, isWords(language) && "!font-sans !whitespace-pre-wrap")}>{children}</code>
        </pre>
      );
    }
    return (
      <code>{children}</code>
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
          className="aui-md"
          smooth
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
