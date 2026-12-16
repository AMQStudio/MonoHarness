import { Loader2 } from "lucide-react";
import { useEffect, useState } from "react";
import readXlsxFile from "read-excel-file/browser";
import JSZip from "jszip";
import { DataTableView, type TableSheet } from "./DataTableView";
import { cn } from "@/lib/utils";

function formatCellValue(value: unknown): string {
  if (value === null || value === undefined) return "";
  if (value instanceof Date) return Number.isNaN(value.getTime()) ? "" : value.toISOString().slice(0, 10);
  return String(value);
}

async function parseOdsBuffer(buffer: ArrayBuffer): Promise<TableSheet[]> {
  const zip = await JSZip.loadAsync(buffer);
  const xmlText = await zip.file("content.xml")?.async("text");
  if (!xmlText) return [];
  const doc = new DOMParser().parseFromString(xmlText, "text/xml");
  const tables = Array.from(doc.getElementsByTagName("table:table"));
  return tables.map((table, idx) => {
    const sheetName = table.getAttribute("table:name") || `Sheet ${idx + 1}`;
    const rowNodes = Array.from(table.getElementsByTagName("table:table-row"));
    const rows: string[][] = [];
    for (const rNode of rowNodes) {
      const cells = Array.from(rNode.children).filter((el) => el.tagName === "table:table-cell");
      const rowVals: string[] = [];
      for (const cell of cells) {
        const repeatRaw = Number.parseInt(cell.getAttribute("table:number-columns-repeated") ?? "1", 10);
        const repeat = Number.isFinite(repeatRaw) && repeatRaw > 0 && repeatRaw <= 64 ? repeatRaw : 1;
        const text = Array.from(cell.getElementsByTagName("text:p"))
          .map((p) => p.textContent ?? "")
          .join("\n");
        for (let r = 0; r < repeat; r += 1) {
          rowVals.push(text);
        }
      }
      while (rowVals.length > 0 && rowVals[rowVals.length - 1] === "") {
        rowVals.pop();
      }
      if (rowVals.length > 0) rows.push(rowVals);
    }
    return { name: sheetName, rows };
  });
}

export default function SpreadsheetViewer({
  name,
  buffer,
}: {
  name: string;
  buffer: ArrayBuffer;
}) {
  const [sheets, setSheets] = useState<TableSheet[]>([]);
  const [activeSheet, setActiveSheet] = useState(0);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let alive = true;
    setLoading(true);
    setError(null);
    setActiveSheet(0);
    const isOds = name.toLowerCase().endsWith(".ods");
    const run = async () => {
      if (isOds) {
        return parseOdsBuffer(buffer);
      }
      const parsed = await readXlsxFile(buffer);
      return parsed.map((s) => ({
        name: s.sheet || "Sheet",
        rows: s.data.map((row) => row.map(formatCellValue)),
      }));
    };
    void run()
      .then((res) => {
        if (!alive) return;
        setSheets(res);
        setLoading(false);
      })
      .catch((e) => {
        if (!alive) return;
        setError(e instanceof Error ? e.message : "Could not parse spreadsheet");
        setLoading(false);
      });
    return () => {
      alive = false;
    };
  }, [name, buffer]);

  if (loading) {
    return (
      <div className="flex items-center justify-center p-8 text-xs text-mutedfg" data-testid="spreadsheet-loading">
        <Loader2 className="mr-2 size-4 animate-spin" aria-hidden="true" />
        Loading spreadsheet…
      </div>
    );
  }

  if (error || sheets.length === 0) {
    return (
      <div className="p-6 text-center text-xs text-mutedfg" data-testid="spreadsheet-fallback">
        {error ?? "This spreadsheet contains no readable sheets. Click Download to open it locally."}
      </div>
    );
  }

  const current = sheets[Math.min(activeSheet, sheets.length - 1)];

  return (
    <div className="flex min-h-0 flex-1 flex-col" data-testid="spreadsheet-viewer">
      {sheets.length > 1 ? (
        <div className="flex items-center gap-1 overflow-x-auto border-b border-border bg-surface2/40 px-3 py-1.5" role="tablist" aria-label="Sheets">
          {sheets.map((s, idx) => (
            <button
              key={`${s.name}-${idx}`}
              type="button"
              role="tab"
              aria-selected={idx === activeSheet}
              onClick={() => setActiveSheet(idx)}
              className={cn(
                "shrink-0 rounded-md px-2.5 py-1 text-xs font-medium transition-colors",
                idx === activeSheet ? "bg-surface text-fg shadow-xs" : "text-mutedfg hover:text-fg",
              )}
            >
              {s.name}
            </button>
          ))}
        </div>
      ) : null}
      <DataTableView rows={current.rows} testId="spreadsheet-table" />
    </div>
  );
}
