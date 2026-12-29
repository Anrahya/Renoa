import { useEffect, useMemo, useReducer, useState } from "react";
import {
  ArrowClockwise, ArrowRight, CheckCircle, Clock, Code, HardDrives, PaperPlaneTilt, Pulse,
  Stack, TerminalWindow, WarningCircle,
} from "@phosphor-icons/react";
import { HistoryDrawer } from "./history-drawer";
import { HostShell } from "./host-shell";
import type { HostRoute } from "./host-navigation";
import { projectTask, taskKind, type TaskState, type TaskView } from "./task-model";
import { TaskTranscript } from "./task-timeline";
import { TaskComposer } from "./task-composer";
import type { ControlRoomController } from "./use-control-room";
import {
  extractTaskArtifacts, initialArtifactPanelState, mergeArtifacts, newestTaskArtifactId,
  reduceArtifactPanel, shareArtifact,
} from "./artifact-model";
import { PreviewPanel } from "./preview-panel";
import { useHostArtifacts } from "./use-host-artifacts";

const taskRoute: HostRoute = { view: "work", agent: null, section: "work" };

function shellStatus(connection: ControlRoomController["connection"]): "connecting" | "connected" | "reconnecting" | "locked" {
  if (connection === "connected") return "connected";
  if (connection === "connecting") return "connecting";
  if (connection === "disconnected") return "reconnecting";
  return "locked";
}

function taskHref(view: HostRoute["view"]): string {
  return view === "work" ? "/?tasks" : `/?host#${view}`;
}

export function Workspace({ control, preview = false }: { readonly control: ControlRoomController; readonly preview?: boolean }) {
  const [historyOpen, setHistoryOpen] = useState(false);
  const taskViews = useMemo(
    () => control.tasks.map((task) =>
      projectTask(task, control.events[task.taskId] ?? [], control.attachedTaskIds.has(task.taskId))),
    [control.attachedTaskIds, control.events, control.tasks],
  );
  const selected = taskViews.find((task) => task.taskId === control.selectedTaskId);
  const selectedEvents = selected === undefined ? [] : (control.events[selected.taskId] ?? []);
  const live = selected === undefined ? undefined : control.live[selected.taskId];
  const connected = control.connection === "connected";
  const hostArtifacts = useHostArtifacts(connected);
  const taskArtifacts = useMemo(() => extractTaskArtifacts(selectedEvents), [selectedEvents]);
  const artifacts = useMemo(
    () => mergeArtifacts(taskArtifacts, hostArtifacts.sites, hostArtifacts.apps),
    [hostArtifacts.apps, hostArtifacts.sites, taskArtifacts],
  );
  const newestTaskId = newestTaskArtifactId(taskArtifacts);
  const [panel, dispatchPanel] = useReducer(
    reduceArtifactPanel,
    undefined,
    () => reduceArtifactPanel(initialArtifactPanelState, {
      type: "sync", artifacts, newestTaskArtifactId: newestTaskId,
    }),
  );
  const [takeover, setTakeover] = useState(false);

  useEffect(() => {
    dispatchPanel({ type: "sync", artifacts, newestTaskArtifactId: newestTaskId });
  }, [artifacts, newestTaskId]);

  useEffect(() => {
    if (newestTaskId !== null && connected) hostArtifacts.refresh();
  }, [connected, hostArtifacts.refresh, newestTaskId]);

  useEffect(() => {
    if (!takeover || !panel.open) return;
    const onKey = (event: KeyboardEvent) => { if (event.key === "Escape") setTakeover(false); };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [panel.open, takeover]);

  useEffect(() => {
    if (!panel.open) setTakeover(false);
  }, [panel.open]);

  function focusComposer(): void {
    document.getElementById("task-command")?.focus();
  }

  function openShare(path: string): void {
    const artifact = shareArtifact(path);
    if (artifact !== null) dispatchPanel({ type: "select", id: artifact.id });
  }

  function openArtifact(id: string): void {
    setTakeover(false);
    dispatchPanel({ type: "select", id });
  }

  return <HostShell
    route={taskRoute}
    snapshot={null}
    status={shellStatus(control.connection)}
    preview={preview}
    receivedAt={null}
    refresh={() => void control.refresh()}
    logout={() => void control.leave()}
    navigationHref={taskHref}
    taskPalette={{
      tasks: control.tasks,
      onSelectTask: (taskId) => void control.selectTask(taskId),
      onNewTask: focusComposer,
      artifacts,
      onPreviewArtifact: openArtifact,
    }}
    onNewTask={focusComposer}
  >
    {control.error !== null && <div className="workspace-banner workspace-banner-error" role="alert">
      <WarningCircle size={18} weight="fill" aria-hidden="true" />
      <span>{control.error}</span>
      {control.connection === "disconnected" && <button onClick={() => void control.reconnect()} disabled={control.busy}>Reconnect</button>}
    </div>}
    {control.pendingCount > 0 && <div className="workspace-banner workspace-banner-pending">
      <ArrowClockwise size={18} aria-hidden="true" />
      <span>{control.pendingCount} durable command{control.pendingCount === 1 ? "" : "s"} awaiting acknowledgement</span>
      <button onClick={() => void control.retryPending()} disabled={control.busy || !connected}>Retry</button>
    </div>}
    <main id="host-main" className={`workspace-grid ${panel.open ? "with-preview" : ""} ${takeover && panel.open ? "preview-takeover" : ""}`.trim()}>
      <aside className="task-rail" aria-label="Tasks">
        <div className="rail-heading">
          <div><span className="eyebrow">Your work</span><h1>Tasks</h1></div>
          <button className="icon-button" title="Refresh tasks" aria-label="Refresh tasks" onClick={() => void control.refresh()} disabled={control.busy || !connected}>
            <ArrowClockwise size={19} aria-hidden="true" />
          </button>
        </div>
        <div className="task-list">
          {taskViews.length === 0 ? <div className="empty-tasks">
            <Stack size={26} aria-hidden="true" /><strong>No tasks assigned</strong><span>The Host returned an empty task list.</span>
          </div> : taskViews.map((task) => <TaskPod key={task.taskId} task={task} selected={task.taskId === control.selectedTaskId}
            disabled={!connected} onSelect={() => void control.selectTask(task.taskId)} />)}
        </div>
      </aside>
      <section className="task-stage" aria-live="polite">
        {selected === undefined ? <div className="no-selection">
          <Stack size={34} aria-hidden="true" /><h2>Select a task</h2>
          <p>Open one of the Host tasks to load its durable history and talk to your agent.</p>
        </div> : <>
          <div className="stage-heading">
            <div><span className="eyebrow">{taskKind(selected.target)}</span><h2>{selected.title}</h2><p>{selected.target}</p></div>
            <StateBadge state={selected.state} />
          </div>
          <div className={`task-status-line state-${selected.state}`}>
            <StateIcon state={selected.state} size={18} />
            <div><strong>{stateLabel(selected.state)}</strong><span>{selected.detail}</span></div>
            {selected.state === "working" && <div className="working-track"><span /></div>}
          </div>
          <div className="task-facts" aria-label="Task metadata">
            <Fact icon={Pulse} label="Events" value={String(selected.eventCount)} />
            <Fact icon={Clock} label="Last event" value={formatTime(selected.lastRecordedAtMs)} />
            <Fact icon={TerminalWindow} label="Target" value={selected.target} wide />
          </div>
          <div className="stage-actions">
            <button className="secondary-button" onClick={() => setHistoryOpen(true)}><Pulse size={18} aria-hidden="true" />View history</button>
            {!panel.open && <button className="secondary-button" onClick={() => dispatchPanel({ type: "open", artifacts })}>
              <Stack size={18} aria-hidden="true" />Preview{artifacts.length > 0 ? ` (${artifacts.length})` : ""}
            </button>}
          </div>
          <TaskTranscript events={selectedEvents} live={live} onOpenShare={openShare} />
          {connected ? <TaskComposer key={selected.taskId} task={selected} busy={control.busy} connected={connected}
            onSubmit={(text, options) => control.submit(text, options)} />
            : <p className="composer-offline">Reconnect to send a message.</p>}
        </>}
      </section>
      {panel.open && <PreviewPanel
        artifacts={artifacts}
        selectedId={panel.selectedId}
        takeover={takeover && panel.open}
        busy={hostArtifacts.busy}
        loading={hostArtifacts.loading}
        notice={hostArtifacts.notice}
        error={hostArtifacts.error}
        onSelect={(id) => dispatchPanel({ type: "select", id })}
        onDismiss={() => { setTakeover(false); dispatchPanel({ type: "dismiss" }); }}
        onTakeover={setTakeover}
        onRefresh={hostArtifacts.refresh}
        onUnpublish={(name) => void hostArtifacts.unpublish(name)}
        onStopApp={(name) => void hostArtifacts.stopApp(name)}
      />}
    </main>
    <HistoryDrawer events={selectedEvents} open={historyOpen} onClose={() => setHistoryOpen(false)} />
  </HostShell>;
}

function TaskPod({ task, selected, disabled, onSelect }: { readonly task: TaskView; readonly selected: boolean; readonly disabled: boolean; readonly onSelect: () => void }) {
  const PodIcon = task.target.startsWith("telegram:") ? PaperPlaneTilt : task.target.startsWith("service:") ? HardDrives : Code;
  return <button className={`task-pod ${selected ? "selected" : ""}`} onClick={onSelect} aria-pressed={selected} disabled={disabled}>
    <div className="pod-visual"><PodIcon size={22} weight="duotone" aria-hidden="true" /></div>
    <div className="pod-copy"><strong>{task.title}</strong><span>{task.target}</span></div>
    <div className={`pod-state ${task.state}`} title={stateLabel(task.state)}><StateIcon state={task.state} size={15} /></div>
    <ArrowRight className="pod-arrow" size={17} aria-hidden="true" />
  </button>;
}

function StateBadge({ state }: { readonly state: TaskState }) {
  return <div className={`state-badge ${state}`}><StateIcon state={state} size={16} /><span>{stateLabel(state)}</span></div>;
}

function StateIcon({ state, size }: { readonly state: TaskState; readonly size: number }) {
  if (state === "ready") return <CheckCircle size={size} weight="fill" aria-hidden="true" />;
  if (state === "working" || state === "queued") return <Pulse size={size} weight="bold" aria-hidden="true" />;
  return <WarningCircle size={size} weight="fill" aria-hidden="true" />;
}

function Fact({ icon: Icon, label, value, wide = false }: { readonly icon: typeof Pulse; readonly label: string; readonly value: string; readonly wide?: boolean }) {
  return <div className={`fact ${wide ? "wide" : ""}`} title={`${label}: ${value}`}><Icon size={19} aria-hidden="true" /><div><span>{label}</span><strong>{value}</strong></div></div>;
}

function stateLabel(state: TaskState): string {
  if (state === "ready") return "Quiet";
  if (state === "queued") return "Scheduled";
  if (state === "working") return "Working";
  if (state === "failed") return "Failed";
  return "Cancelled";
}

function formatTime(value: number | null): string {
  if (value === null) return "No timestamp";
  return new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" }).format(value);
}
