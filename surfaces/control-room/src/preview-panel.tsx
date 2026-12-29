import { useEffect, useState } from "react";
import {
  ArrowClockwise, ArrowSquareOut, ArrowsOutSimple, X,
} from "@phosphor-icons/react";
import { safeArtifactUrl } from "./host-artifacts-client";
import { safeSharePath, type PreviewArtifact } from "./artifact-model";
import "./styles/preview-panel.css";

function guidance(kind: "site" | "app" | "share"): { title: string; body: string } {
  if (kind === "share") {
    return {
      title: "This link cannot be previewed",
      body: "Shared files open through a validated /s/ link. Ask the agent to share the file again.",
    };
  }
  return {
    title: "Preview needs the Host gateway",
    body: "Set site_origin on the Host, then refresh this list. Until then there is no safe address to frame here.",
  };
}

function Guidance({ kind }: { readonly kind: "site" | "app" | "share" }) {
  const { title, body } = guidance(kind);
  return <div className="artifact-guidance" role="status">
    <strong>{title}</strong>
    <span>{body}</span>
  </div>;
}

/**
 * The single place that frames an artifact. Every source is validated here again, immediately
 * before it can become an iframe src, so a bad value can never turn into a relative or script URL.
 */
export function ArtifactFrame({ artifact }: { readonly artifact: PreviewArtifact }) {
  if (artifact.kind === "share") {
    const src = safeSharePath(artifact.path);
    if (src === null) return <Guidance kind="share" />;
    return <iframe
      className="artifact-frame"
      src={src}
      title={`Preview of ${artifact.name}`}
      referrerPolicy="no-referrer"
    />;
  }
  const src = artifact.url === null ? null : safeArtifactUrl(artifact.url);
  if (src === null) return <Guidance kind={artifact.kind} />;
  return <iframe
    className="artifact-frame"
    src={src}
    title={`Preview of ${artifact.name}`}
    referrerPolicy="no-referrer"
  />;
}

function artifactHref(artifact: PreviewArtifact): string | null {
  if (artifact.kind === "share") return safeSharePath(artifact.path);
  return artifact.url === null ? null : safeArtifactUrl(artifact.url);
}

function kindLabel(artifact: PreviewArtifact): string {
  if (artifact.kind === "share") return "Share";
  return artifact.kind === "site" ? "Site" : "Live app";
}

function stateLabel(artifact: PreviewArtifact): string | null {
  if (artifact.kind !== "app" || artifact.state === null) return null;
  if (artifact.state === "running") return "Running";
  if (artifact.state === "failed") return "Failed";
  return "Stopped";
}

export interface PreviewPanelProps {
  readonly artifacts: readonly PreviewArtifact[];
  readonly selectedId: string | null;
  readonly takeover: boolean;
  readonly busy: boolean;
  readonly loading: boolean;
  readonly notice: string | null;
  readonly error: string | null;
  readonly onSelect: (id: string) => void;
  readonly onDismiss: () => void;
  readonly onTakeover: (takeover: boolean) => void;
  readonly onRefresh: () => void;
  readonly onUnpublish: (name: string) => void;
  readonly onStopApp: (name: string) => void;
}

export function PreviewPanel({
  artifacts, selectedId, takeover, busy, loading, notice, error,
  onSelect, onDismiss, onTakeover, onRefresh, onUnpublish, onStopApp,
}: PreviewPanelProps) {
  const selected = artifacts.find((artifact) => artifact.id === selectedId) ?? artifacts[0] ?? null;
  const [confirmingUnpublish, setConfirmingUnpublish] = useState(false);
  useEffect(() => { setConfirmingUnpublish(false); }, [selected?.id]);
  const href = selected === null ? null : artifactHref(selected);
  const state = selected === null ? null : stateLabel(selected);
  const appState = selected?.kind === "app" ? selected.state : null;

  return <aside className={`preview-panel ${takeover ? "preview-takeover" : ""}`.trim()} aria-label="Artifact preview">
    <header className="preview-header">
      <div>
        <span className="eyebrow">Preview</span>
        <h2>{selected?.name ?? "Nothing selected"}</h2>
      </div>
      <div className="preview-header-actions">
        <button className="icon-button" type="button" aria-label="Refresh artifacts" title="Refresh artifacts"
          onClick={onRefresh} disabled={loading || busy}>
          <ArrowClockwise size={18} aria-hidden="true" />
        </button>
        <button className="icon-button" type="button" aria-label="Collapse preview" title="Collapse preview"
          onClick={onDismiss}>
          <X size={18} aria-hidden="true" />
        </button>
      </div>
    </header>
    {artifacts.length > 0 ? <div className="artifact-bar" role="tablist" aria-label="Artifacts">
      {artifacts.map((artifact) => <button
        key={artifact.id}
        type="button"
        role="tab"
        aria-selected={artifact.id === selected?.id}
        className={`artifact-tab ${artifact.id === selected?.id ? "selected" : ""}`.trim()}
        onClick={() => onSelect(artifact.id)}
      >
        <small>{kindLabel(artifact)}</small>
        <strong>{artifact.name}</strong>
        {artifact.kind === "app" && state !== null && artifact.id === selected?.id && <span className={`artifact-state ${artifact.state ?? ""}`}>{state}</span>}
      </button>)}
    </div> : null}
    {error !== null && <div className="preview-feedback preview-feedback-error" role="alert">{error}</div>}
    {notice !== null && <div className="preview-feedback" role="status">{notice}</div>}
    {selected === null ? <div className="artifact-guidance" role="status">
      <strong>No artifact yet</strong>
      <span>Share a file or publish a site from a task, and it appears here for preview.</span>
    </div> : <>
      <div className="preview-toolbar">
        <div className="preview-toolbar-copy">
          <span className={`artifact-kind ${selected.kind}`}>{kindLabel(selected)}</span>
          {state !== null && <span className={`artifact-state ${appState ?? ""}`}>{state}</span>}
          {selected.kind === "site" && selected.fileCount !== null && <span className="preview-detail">{selected.fileCount} file{selected.fileCount === 1 ? "" : "s"}</span>}
          {selected.kind === "app" && selected.state === "failed" && selected.failureReason !== null &&
            <span className="preview-detail preview-failure">{selected.failureReason}</span>}
        </div>
        <div className="preview-actions">
          <button className="secondary-button" type="button" onClick={() => onTakeover(!takeover)}>
            <ArrowsOutSimple size={15} aria-hidden="true" />{takeover ? "Back to split" : "Expand"}
          </button>
          {href !== null && <a className="secondary-button" href={href} target="_blank" rel="noreferrer noopener">
            <ArrowSquareOut size={15} aria-hidden="true" />Open in new tab
          </a>}
          {selected.kind === "site" && (confirmingUnpublish
            ? <>
                <button className="secondary-button danger-button" type="button" disabled={busy}
                  onClick={() => { setConfirmingUnpublish(false); onUnpublish(selected.name); }}>
                  Confirm unpublish
                </button>
                <button className="secondary-button" type="button" onClick={() => setConfirmingUnpublish(false)}>Cancel</button>
              </>
            : <button className="secondary-button danger-button" type="button" disabled={busy}
                onClick={() => setConfirmingUnpublish(true)}>Unpublish</button>)}
          {selected.kind === "app" && selected.state === "running" &&
            <button className="secondary-button danger-button" type="button" disabled={busy}
              onClick={() => onStopApp(selected.name)}>Stop app</button>}
        </div>
      </div>
      <div className="preview-body">
        <ArtifactFrame artifact={selected} />
      </div>
    </>}
  </aside>;
}
