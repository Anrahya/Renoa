import { useEffect, useMemo, useState } from "react";
import { ArrowClockwise, ArrowSquareOut } from "@phosphor-icons/react";
import { safeArtifactUrl } from "./host-artifacts-client";
import { appArtifactFromHost, siteArtifactFromHost, type PreviewArtifact } from "./artifact-model";
import { ArtifactFrame } from "./preview-panel";
import type { HostArtifactsController } from "./use-host-artifacts";

function stateLabel(state: string | null): string {
  if (state === "running") return "Running";
  if (state === "failed") return "Failed";
  return "Stopped";
}

function hrefFor(artifact: PreviewArtifact): string | null {
  if (artifact.kind === "share" || artifact.url === null) return null;
  return safeArtifactUrl(artifact.url);
}

export function HostArtifactsView({
  artifacts, focusId, onFocusHandled,
}: {
  readonly artifacts: HostArtifactsController;
  readonly focusId?: string | null;
  readonly onFocusHandled?: () => void;
}) {
  const sites = artifacts.sites ?? [];
  const apps = artifacts.apps ?? [];
  const targets = useMemo(
    () => [
      ...sites.map(siteArtifactFromHost),
      ...apps.map(appArtifactFromHost),
    ],
    [apps, sites],
  );
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [confirmingUnpublish, setConfirmingUnpublish] = useState<string | null>(null);
  useEffect(() => {
    if (focusId === null || focusId === undefined) return;
    setSelectedId(focusId);
    onFocusHandled?.();
  }, [focusId, onFocusHandled]);
  useEffect(() => {
    if (confirmingUnpublish !== null && !targets.some((artifact) => artifact.kind === "site" && artifact.name === confirmingUnpublish)) {
      setConfirmingUnpublish(null);
    }
  }, [confirmingUnpublish, targets]);
  useEffect(() => {
    if (selectedId !== null && !targets.some((artifact) => artifact.id === selectedId)) {
      setSelectedId(null);
    }
  }, [selectedId, targets]);
  const selected = targets.find((artifact) => artifact.id === selectedId) ?? null;
  const href = selected === null ? null : hrefFor(selected);
  const unavailable = artifacts.sites === null && artifacts.apps === null;

  return <div className="host-artifacts-view">
    {artifacts.error !== null && <div className="preview-feedback preview-feedback-error" role="alert">
      <span>{artifacts.error}</span>
      <button className="host-link" type="button" onClick={artifacts.refresh}>Retry</button>
    </div>}
    {artifacts.notice !== null && <div className="preview-feedback" role="status">{artifacts.notice}</div>}
    {unavailable && artifacts.loading && <p className="artifact-empty">Reading published sites and live apps…</p>}
    {unavailable && !artifacts.loading && <p className="artifact-empty">
      Published sites and live apps appear here when the Host connection is available.
    </p>}
    <div className="artifacts-columns">
      <section className="artifact-list" aria-label="Published sites">
        <div className="artifact-list-heading">
          <h2>Published sites</h2>
          <button className="icon-button" type="button" aria-label="Refresh artifacts" title="Refresh artifacts"
            onClick={artifacts.refresh} disabled={artifacts.loading || artifacts.busy}>
            <ArrowClockwise size={16} aria-hidden="true" />
          </button>
        </div>
        {!unavailable && sites.length === 0 && <p className="artifact-empty">No sites are published yet.</p>}
        <ul>{targets.filter((artifact) => artifact.kind === "site").map((artifact) => <li key={artifact.id}>
          <button type="button" className={`artifact-row ${artifact.id === selectedId ? "selected" : ""}`.trim()}
            aria-pressed={artifact.id === selectedId} onClick={() => setSelectedId(artifact.id)}>
            <strong>{artifact.name}</strong>
            <span>{artifact.kind === "site" && artifact.fileCount !== null ? `${artifact.fileCount} files · ${artifact.path}` : artifact.path}</span>
          </button>
        </li>)}</ul>
      </section>
      <section className="artifact-list" aria-label="Live apps">
        <div className="artifact-list-heading">
          <h2>Live apps</h2>
        </div>
        {!unavailable && apps.length === 0 && <p className="artifact-empty">No live apps are configured yet.</p>}
        <ul>{targets.filter((artifact) => artifact.kind === "app").map((artifact) => <li key={artifact.id}>
          <button type="button" className={`artifact-row ${artifact.id === selectedId ? "selected" : ""}`.trim()}
            aria-pressed={artifact.id === selectedId} onClick={() => setSelectedId(artifact.id)}>
            <strong>{artifact.name}</strong>
            <span>{artifact.kind === "app" ? `${stateLabel(artifact.state)} · ${artifact.path}` : artifact.path}</span>
          </button>
        </li>)}</ul>
      </section>
    </div>
    {selected !== null && <section className="artifact-preview-card" aria-label={`Preview of ${selected.name}`}>
      <div className="artifact-preview-heading">
        <div>
          <span className="eyebrow">{selected.kind === "site" ? "Published site" : "Live app"}</span>
          <h3>{selected.name}</h3>
        </div>
        <div className="preview-actions">
          {href !== null && <a className="secondary-button" href={href} target="_blank" rel="noreferrer noopener">
            <ArrowSquareOut size={15} aria-hidden="true" />Open in new tab
          </a>}
          {selected.kind === "site" && (confirmingUnpublish === selected.name
            ? <>
                <button className="secondary-button danger-button" type="button" disabled={artifacts.busy}
                  onClick={() => { setConfirmingUnpublish(null); void artifacts.unpublish(selected.name); }}>
                  Confirm unpublish
                </button>
                <button className="secondary-button" type="button" onClick={() => setConfirmingUnpublish(null)}>Cancel</button>
              </>
            : <button className="secondary-button danger-button" type="button" disabled={artifacts.busy}
                onClick={() => setConfirmingUnpublish(selected.name)}>Unpublish</button>)}
          {selected.kind === "app" && selected.state === "running" &&
            <button className="secondary-button danger-button" type="button" disabled={artifacts.busy}
              onClick={() => void artifacts.stopApp(selected.name)}>Stop app</button>}
        </div>
      </div>
      <div className="artifact-preview-body"><ArtifactFrame artifact={selected} /></div>
    </section>}
  </div>;
}
