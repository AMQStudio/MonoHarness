import { Search } from "lucide-react";
import { useMemo, useState } from "react";
import { Input } from "../ui/input";

export interface TableSheet {
  name: string;
  rows: string[][];
}

const MAX_RENDERED_ROWS = 500;

export function DataTableView({
  rows,
  testId = "data-table-view",
}: {
  rows: string[][];
  testId?: string;
}) {
  const [query, setQuery] = useState("");
  const headers = rows[0] ?? [];
  const bodyRows = useMemo(() => rows.slice(1), [rows]);
  const colCount = useMemo(
    () => rows.reduce((max, r) => Math.max(max, r.length), 0),
    [rows],
  );

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return bodyRows;
    return bodyRows.filter((row) =>
      row.some((cell) => cell.toLowerCase().includes(q)),
    );
  }, [bodyRows, query]);

  const visibleRows = filtered.slice(0, MAX_RENDERED_ROWS);

  if (rows.length === 0) {
    return (
      <div className="p-6 text-center text-xs text-mutedfg" data-testid={testId}>
        Empty table
      </div>
    );
  }

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-2 p-3" data-testid={testId}>
      <div className="flex flex-wrap items-center gap-2">
        <div className="relative min-w-40 flex-1">
          <Search className="pointer-events-none absolute left-2.5 top-2 size-3.5 text-mutedfg" aria-hidden="true" />
          <Input
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="Filter rows…"
            aria-label="Filter rows"
            className="h-7 pl-8 text-xs"
          />
        </div>
        <span className="shrink-0 font-mono text-[11px] text-mutedfg">
          {filtered.length} {filtered.length === 1 ? "row" : "rows"} · {colCount} cols
        </span>
      </div>
      <div className="thin-scroll min-h-0 flex-1 overflow-auto rounded-xl border border-border bg-surface">
        <table className="w-full border-collapse text-left text-xs">
          <thead className="sticky top-0 z-10 bg-surface2 text-fg">
            <tr>
              {Array.from({ length: colCount }, (_, idx) => (
                <th
                  key={idx}
                  className="border-b border-r border-border px-2.5 py-1.5 font-semibold last:border-r-0"
                >
                  {headers[idx] || `Col ${idx + 1}`}
                </th>
              ))}
            </tr>
          </thead>
          <tbody>
            {visibleRows.map((row, rIdx) => (
              <tr key={rIdx} className="border-b border-border/60 last:border-b-0 hover:bg-surface2/50">
                {Array.from({ length: colCount }, (_, cIdx) => (
                  <td
                    key={cIdx}
                    className="max-w-64 truncate border-r border-border/50 px-2.5 py-1.5 font-mono text-[11px] text-fg2 last:border-r-0"
                    title={row[cIdx] ?? ""}
                  >
                    {row[cIdx] ?? ""}
                  </td>
                ))}
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      {filtered.length > MAX_RENDERED_ROWS ? (
        <p className="text-[11px] text-mutedfg">
          Showing first {MAX_RENDERED_ROWS} of {filtered.length} matching rows.
        </p>
      ) : null}
    </div>
  );
}
