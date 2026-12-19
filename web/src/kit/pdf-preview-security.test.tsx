import { render, screen } from "@testing-library/react";
import { MotionConfig } from "motion/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useStore } from "../store";
import { MonoClientProvider } from "./MonoClientProvider";
import { UniversalFilePreview } from "./UniversalFilePreview";

function bytesOf(str: string): Uint8Array<ArrayBuffer> {
  const enc = new TextEncoder().encode(str);
  const copy = new Uint8Array(new ArrayBuffer(enc.byteLength));
  copy.set(enc);
  return copy;
}

function renderPreview(name: string, mime: string, bytes: Uint8Array<ArrayBuffer>) {
  return render(
    <MotionConfig reducedMotion="user">
      <MonoClientProvider>
        <UniversalFilePreview name={name} mime={mime} bytes={bytes} />
      </MonoClientProvider>
    </MotionConfig>,
  );
}

const origCreateObjectUrl = URL.createObjectURL;
const origRevokeObjectUrl = URL.revokeObjectURL;
let blobs: Blob[] = [];

beforeEach(() => {
  blobs = [];
  Object.defineProperty(URL, "createObjectURL", {
    value: vi.fn((blob: Blob) => {
      blobs.push(blob);
      return `blob:pdf-${blobs.length}`;
    }),
    configurable: true,
  });
  Object.defineProperty(URL, "revokeObjectURL", { value: vi.fn(), configurable: true });
  useStore.setState({ resolvedLocale: "en", localeSetting: "en" });
});

afterEach(() => {
  Object.defineProperty(URL, "createObjectURL", { value: origCreateObjectUrl, configurable: true });
  Object.defineProperty(URL, "revokeObjectURL", { value: origRevokeObjectUrl, configurable: true });
  vi.restoreAllMocks();
});

describe("PDF preview never renders a page in the app origin", () => {
  it("does not frame HTML that a caller names .pdf and types text/html", () => {
    renderPreview("assets/doc.pdf", "text/html", bytesOf("<script>parent.document.title='pwned'</script>"));

    expect(screen.getByTestId("universal-pdf-preview").querySelector("iframe")).toBeNull();
    expect(screen.getByTestId("universal-binary-fallback")).toBeInTheDocument();
    expect(blobs).toHaveLength(0);
  });

  it("frames a real PDF as application/pdf whatever mime the caller passes", () => {
    renderPreview("report.pdf", "text/html", bytesOf("%PDF-1.7\n%\u00e2\u00e3"));

    const iframe = screen.getByTestId("universal-pdf-preview").querySelector("iframe");
    expect(iframe).toHaveAttribute("src", "blob:pdf-1");
    expect(blobs.map((b) => b.type)).toEqual(["application/pdf"]);
  });
});
