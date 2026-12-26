import { Loader2 } from "lucide-react";
import { useEffect, useState } from "react";
import readXlsxFile from "read-excel-file/browser";
import JSZip from "jszip";
import { DataTableView, type TableSheet } from "./DataTableView";
import { useT } from "../useT";
import { cn } from "../../lib/utils";

function formatCellValue(value: unknown): string {
  if (value === null || value === undefined) return "";
  if (value instanceof Date) return Number.isNaN(value.getTime()) ? "" : value.toISOString().slice(0, 10);
  return String(value);
}

function parseCellCoord(ref: string): { row: number; col: number } | null {
  const clean = ref.replace(/\$/g, "").trim().toUpperCase();
  let col = 0;
  let idx = 0;
  while (idx < clean.length) {
    const code = clean.charCodeAt(idx);
    if (code < 65 || code > 90) break;
    col = col * 26 + (code - 64);
    idx += 1;
  }
  if (idx === 0 || idx >= clean.length) return null;
  const rowNum = Number.parseInt(clean.slice(idx), 10);
  if (!Number.isFinite(rowNum) || rowNum < 1) return null;
  return { row: rowNum - 1, col: col - 1 };
}

function splitTopLevelArgs(argsText: string): string[] {
  const parts: string[] = [];
  let depth = 0;
  let start = 0;
  for (let i = 0; i < argsText.length; i += 1) {
    const ch = argsText[i];
    if (ch === "(") depth += 1;
    else if (ch === ")" && depth > 0) depth -= 1;
    else if (ch === "," && depth === 0) {
      parts.push(argsText.slice(start, i).trim());
      start = i + 1;
    }
  }
  const tail = argsText.slice(start).trim();
  if (tail) parts.push(tail);
  return parts;
}

/**
 * Evaluates basic Excel formulas (`SUM`, `AVERAGE`, `COUNT`, `MIN`, `MAX`, cell refs, and `+ - * /`)
 * cleanly in linear time without `eval`.
 */
export function evaluateFormulaExpression(
  rawFormula: string,
  getCell: (row: number, col: number) => string,
  visited = new Set<string>(),
): number | null {
  const stripped = rawFormula.trim().replace(/^=/, "").trim();
  if (!stripped) return null;

  const collectArgNumbers = (arg: string): number[] => {
    const colon = arg.indexOf(":");
    if (colon > 0) {
      const a = parseCellCoord(arg.slice(0, colon));
      const b = parseCellCoord(arg.slice(colon + 1));
      if (!a || !b) return [];
      const r0 = Math.min(a.row, b.row);
      const r1 = Math.max(a.row, b.row);
      const c0 = Math.min(a.col, b.col);
      const c1 = Math.max(a.col, b.col);
      const nums: number[] = [];
      for (let r = r0; r <= r1; r += 1) {
        for (let c = c0; c <= c1; c += 1) {
          const val = Number(getCell(r, c));
          if (Number.isFinite(val) && getCell(r, c).trim() !== "") nums.push(val);
        }
      }
      return nums;
    }
    const single = evaluateFormulaExpression(arg, getCell, visited);
    return single !== null && Number.isFinite(single) ? [single] : [];
  };

  // Evaluate aggregate calls left-to-right first if expression is a single function call
  const openIdx = stripped.indexOf("(");
  if (openIdx > 0 && stripped.endsWith(")")) {
    const fnName = stripped.slice(0, openIdx).trim().toUpperCase();
    if (/^[A-Z]+$/.test(fnName)) {
      let depth = 0;
      let wrapsWhole = true;
      for (let i = openIdx; i < stripped.length; i += 1) {
        if (stripped[i] === "(") depth += 1;
        else if (stripped[i] === ")") depth -= 1;
        if (depth === 0 && i < stripped.length - 1) {
          wrapsWhole = false;
          break;
        }
      }
      if (wrapsWhole) {
        const args = splitTopLevelArgs(stripped.slice(openIdx + 1, -1));
        const values = args.flatMap(collectArgNumbers);
        if (fnName === "SUM") return values.reduce((acc, v) => acc + v, 0);
        if (fnName === "AVERAGE" || fnName === "AVG") {
          return values.length > 0 ? values.reduce((acc, v) => acc + v, 0) / values.length : 0;
        }
        if (fnName === "COUNT") return values.length;
        if (fnName === "MIN") return values.length > 0 ? Math.min(...values) : 0;
        if (fnName === "MAX") return values.length > 0 ? Math.max(...values) : 0;
      }
    }
  }

  // Recursive descent arithmetic parser over numbers, cell refs, and ()
  let pos = 0;
  const skipWs = () => {
    while (pos < stripped.length && (stripped[pos] === " " || stripped[pos] === "\t")) pos += 1;
  };
  const parseExpr = (): number | null => {
    let left = parseTerm();
    if (left === null) return null;
    for (;;) {
      skipWs();
      const op = stripped[pos];
      if (op !== "+" && op !== "-") break;
      pos += 1;
      const right = parseTerm();
      if (right === null) return null;
      left = op === "+" ? left + right : left - right;
    }
    return left;
  };
  const parseTerm = (): number | null => {
    let left = parseFactor();
    if (left === null) return null;
    for (;;) {
      skipWs();
      const op = stripped[pos];
      if (op !== "*" && op !== "/") break;
      pos += 1;
      const right = parseFactor();
      if (right === null) return null;
      left = op === "*" ? left * right : right === 0 ? 0 : left / right;
    }
    return left;
  };
  const parseFactor = (): number | null => {
    skipWs();
    if (stripped[pos] === "(") {
      pos += 1;
      const inner = parseExpr();
      skipWs();
      if (stripped[pos] === ")") pos += 1;
      return inner;
    }
    if (stripped[pos] === "-") {
      pos += 1;
      const v = parseFactor();
      return v === null ? null : -v;
    }
    const start = pos;
    while (pos < stripped.length && /[A-Za-z0-9.$]/.test(stripped[pos])) pos += 1;
    const tok = stripped.slice(start, pos);
    if (!tok) return null;
    if (/^[0-9]+(\.[0-9]+)?$/.test(tok)) return Number(tok);
    const coord = parseCellCoord(tok);
    if (coord) {
      const key = `${coord.row}:${coord.col}`;
      if (visited.has(key)) return null;
      visited.add(key);
      const raw = getCell(coord.row, coord.col).trim();
      if (!raw) return 0;
      const n = Number(raw);
      return Number.isFinite(n) ? n : 0;
    }
    return null;
  };

  const out = parseExpr();
  skipWs();
  return out !== null && pos === stripped.length && Number.isFinite(out) ? out : null;
}

async function fillXlsxMissingFormulaValues(buffer: ArrayBuffer, sheets: TableSheet[]): Promise<TableSheet[]> {
  try {
    const zip = await JSZip.loadAsync(buffer);
    const xmlEntries = Object.keys(zip.files)
      .filter((name) => name.startsWith("xl/worksheets/sheet") && name.endsWith(".xml"))
      .sort((a, b) => a.localeCompare(b, undefined, { numeric: true }));
    if (xmlEntries.length === 0) return sheets;

    return await Promise.all(
      sheets.map(async (sheet, idx) => {
        const entryName = xmlEntries[idx];
        const xmlText = entryName ? await zip.file(entryName)?.async("text") : undefined;
        if (!xmlText) return sheet;
        const doc = new DOMParser().parseFromString(xmlText, "text/xml");
        const cells = Array.from(doc.getElementsByTagName("c"));
        const formulas: Array<{ row: number; col: number; formula: string }> = [];
        let maxRow = sheet.rows.length;
        let maxCol = sheet.rows.reduce((m, r) => Math.max(m, r.length), 0);
        for (const cNode of cells) {
          const ref = cNode.getAttribute("r");
          const fNode = cNode.getElementsByTagName("f")[0];
          const formula = fNode?.textContent?.trim();
          if (!ref || !formula) continue;
          const coord = parseCellCoord(ref);
          if (!coord) continue;
          maxRow = Math.max(maxRow, coord.row + 1);
          maxCol = Math.max(maxCol, coord.col + 1);
          formulas.push({ row: coord.row, col: coord.col, formula });
        }
        if (formulas.length === 0) return sheet;

        const rows = sheet.rows.map((r) => [...r]);
        while (rows.length < maxRow) rows.push([]);
        for (const r of rows) {
          while (r.length < maxCol) r.push("");
        }
        const getCell = (r: number, c: number) => rows[r]?.[c] ?? "";
        for (const f of formulas) {
          if (getCell(f.row, f.col).trim() !== "") continue;
          const evaluated = evaluateFormulaExpression(f.formula, getCell);
          if (evaluated !== null) {
            rows[f.row][f.col] = Number.isInteger(evaluated) ? String(evaluated) : String(Number(evaluated.toFixed(4)));
          }
        }
        return { ...sheet, rows };
      }),
    );
  } catch {
    return sheets;
  }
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
  const t = useT();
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
      const baseSheets = parsed.map((s) => ({
        name: s.sheet || t.sheetDefault,
        rows: s.data.map((row) => row.map(formatCellValue)),
      }));
      return fillXlsxMissingFormulaValues(buffer, baseSheets);
    };
    void run()
      .then((res) => {
        if (!alive) return;
        setSheets(res);
        setLoading(false);
      })
      .catch((e) => {
        if (!alive) return;
        setError(e instanceof Error ? e.message : t.spreadsheetParseError);
        setLoading(false);
      });
    return () => {
      alive = false;
    };
  }, [name, buffer, t.sheetDefault, t.spreadsheetParseError]);

  if (loading) {
    return (
      <div className="mono-late flex items-center justify-center p-8 text-xs text-mutedfg" data-testid="spreadsheet-loading">
        <Loader2 className="mr-2 size-4 animate-spin" aria-hidden="true" />
        {t.loadingSpreadsheet}
      </div>
    );
  }

  if (error || sheets.length === 0) {
    return (
      <div className="p-6 text-center text-xs text-mutedfg" data-testid="spreadsheet-fallback">
        {error ?? t.spreadsheetEmpty}
      </div>
    );
  }

  const current = sheets[Math.min(activeSheet, sheets.length - 1)];

  return (
    <div className="flex min-h-0 flex-1 flex-col" data-testid="spreadsheet-viewer">
      {sheets.length > 1 ? (
        <div className="flex items-center gap-1 overflow-x-auto border-b border-border bg-surface2/40 px-3 py-1.5" role="tablist" aria-label={t.sheetsLabel}>
          {sheets.map((s, idx) => (
            <button
              key={`${s.name}-${idx}`}
              type="button"
              role="tab"
              aria-selected={idx === activeSheet}
              onClick={() => setActiveSheet(idx)}
              className={cn(
                "shrink-0 rounded-md px-2.5 py-1 text-xs font-medium transition-colors",
                idx === activeSheet ? "bg-surface text-fg" : "text-mutedfg hover:text-fg",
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
