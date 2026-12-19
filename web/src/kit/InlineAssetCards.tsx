import { Download, Eye, FolderOpen, Loader2 } from "lucide-react";
import { useMemo, useState } from "react";
import { formatBytes } from "../lib/utils";
import { useStore } from "../store";
import { isMockApi } from "../api/client";
import { base64ToUint8Array } from "./UniversalFilePreview";
import { useMonoApi } from "./MonoClientProvider";
import { Button } from "./ui/button";
import { useT } from "./useT";
import { type WorkspaceAssetRef, INLINE_PREVIEWABLE_ASSET_EXTS } from "./workspaceAssets";
import { AssetIcon } from "./AssistantMedia";

export function InlineAssetCards({ assets }: { assets: WorkspaceAssetRef[] }) {
  const t = useT();
  const api = useMonoApi();
  const activeSoulId = useStore((s) => s.activeSoulId);
  const plugins = useStore((s) => s.plugins);
  const openWorkspaceFilePreview = useStore((s) => s.openWorkspaceFilePreview);
  const createArtifactFromCode = useStore((s) => s.createArtifactFromCode);
  const toast = useStore((s) => s.toast);
  const [downloadingPath, setDownloadingPath] = useState<string | null>(null);
  const workspacePluginId = useMemo(
    () => plugins.find((p) => /^(plugin-|mono-)?workspace$/.test(p.id))?.id ?? "workspace",
    [plugins],
  );

  async function downloadAsset(asset: WorkspaceAssetRef) {
    if (!isMockApi() && typeof api.workspaceFileUrl === "function") {
      const a = document.createElement("a");
      a.href = api.workspaceFileUrl(asset.path, {
        soulId: activeSoulId ?? undefined,
        pluginId: workspacePluginId,
        download: true,
      });
      a.download = asset.name;
      a.click();
      return;
    }
    setDownloadingPath(asset.path);
    try {
      const data = await api.workspaceReadBinary(asset.path, activeSoulId ?? undefined, workspacePluginId);
      const bytes = base64ToUint8Array(data.content_base64);
      const blob = new Blob([bytes], { type: data.mime || asset.mime || "application/octet-stream" });
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = asset.name;
      a.click();
      URL.revokeObjectURL(url);
    } catch (e) {
      toast("err", e instanceof Error ? e.message : t.errorGeneric);
    } finally {
      setDownloadingPath((cur) => (cur === asset.path ? null : cur));
    }
  }

  return (
    <div className="mt-2.5 flex flex-wrap gap-2" data-testid="inline-asset-cards">
      {assets.map((asset) => {
        const parentDir = asset.path.includes("/") ? asset.path.slice(0, asset.path.lastIndexOf("/")) : "";
        return (
          <div
            key={asset.path}
            data-testid="inline-asset-card"
            className="flex w-full min-w-0 max-w-full items-center gap-2.5 rounded-xl border border-border bg-surface2/60 px-3 py-2 sm:w-auto sm:min-w-[280px] sm:flex-1 sm:max-w-sm"
          >
            <div className="flex size-8 shrink-0 items-center justify-center rounded-lg border border-border bg-surface">
              <AssetIcon name={asset.name} mime={asset.mime} />
            </div>
            <div className="min-w-0 flex-1 basis-0">
              <div className="flex min-w-0 items-center gap-1.5">
                <span className="min-w-0 flex-1 truncate text-xs font-semibold text-fg" title={asset.path}>
                  {asset.name}
                </span>
                <span className="shrink-0 rounded bg-surface px-1.5 py-px font-mono text-[10px] font-medium text-mutedfg">
                  {asset.ext}
                </span>
              </div>
              {parentDir || asset.sizeBytes != null ? (
                <p className="truncate text-[11px] text-mutedfg">
                  {parentDir}
                  {parentDir && asset.sizeBytes != null ? " · " : ""}
                  {asset.sizeBytes != null ? formatBytes(asset.sizeBytes) : ""}
                </p>
              ) : null}
            </div>
            <div className="flex shrink-0 items-center gap-1">
              <Button
                type="button"
                size="xs"
                variant="outline"
                aria-label={`${t.preview}: ${asset.name}`}
                onClick={() => openWorkspaceFilePreview({ path: asset.path, name: asset.name, mime: asset.mime })}
              >
                <Eye className="size-3" aria-hidden="true" />
                <span className="hidden sm:inline">{t.preview}</span>
              </Button>
              {INLINE_PREVIEWABLE_ASSET_EXTS.has(asset.ext) ? (
                <Button
                  type="button"
                  size="xs"
                  variant="outline"
                  data-testid="inline-artifact-preview-btn"
                  onClick={() => {
                    if (asset.inlineContent) {
                      const kind = asset.ext === "MMD" || asset.ext === "MERMAID" ? "mermaid" : "html";
                      void createArtifactFromCode(asset.inlineContent, kind, asset.name, { open: true, origin: "manual" });
                    } else {
                      openWorkspaceFilePreview({ path: asset.path, name: asset.name, mime: asset.mime });
                    }
                  }}
                >
                  <FolderOpen className="size-3" aria-hidden="true" />
                  <span className="hidden sm:inline">{t.openInArtifacts}</span>
                </Button>
              ) : null}
              <Button
                type="button"
                size="xs"
                variant="outline"
                disabled={downloadingPath === asset.path}
                aria-label={`${t.download}: ${asset.name}`}
                onClick={() => void downloadAsset(asset)}
              >
                {downloadingPath === asset.path ? (
                  <Loader2 className="size-3 animate-spin" aria-hidden="true" />
                ) : (
                  <Download className="size-3" aria-hidden="true" />
                )}
                <span className="hidden sm:inline">{t.download}</span>
              </Button>
            </div>
          </div>
        );
      })}
    </div>
  );
}
