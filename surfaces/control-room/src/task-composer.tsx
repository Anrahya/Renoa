import { useEffect, useState, type FormEvent, type KeyboardEvent } from "react";
import { ArrowClockwise, PaperPlaneTilt } from "@phosphor-icons/react";
import type { SubmitTextOptions } from "@renoa/rcp-client/browser";
import { Button } from "@/components/ui/button";
import { parseCreationOptions, readOwner, type CreationOptions } from "./agent-onboarding-client";
import type { TaskView } from "./task-model";
import {
  TaskModelPicker, modelOption, modelSwitchCommand, reasoningSwitchCommand,
} from "./task-model-picker";

export function TaskComposer({ task, busy, connected, onSubmit }: {
  readonly task: TaskView;
  readonly busy: boolean;
  readonly connected: boolean;
  readonly onSubmit: (text: string, options?: SubmitTextOptions) => Promise<void>;
}) {
  const [text, setText] = useState("");
  const [mode, setMode] = useState<"queue" | "steer">("queue");
  const [sending, setSending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [options, setOptions] = useState<CreationOptions | null>(null);
  const [optionsError, setOptionsError] = useState<string | null>(null);
  const [model, setModel] = useState("");
  const [reasoning, setReasoning] = useState("");
  const running = task.state === "working" || task.state === "queued";
  const disabled = busy || sending || !connected;

  useEffect(() => {
    const controller = new AbortController();
    readOwner("/v1/host/agents/options", parseCreationOptions, controller.signal)
      .then((value) => {
        setOptions(value);
        setOptionsError(null);
        // The Host's creation default is not the task's live session model; wait for an explicit switch.
        setModel("");
        setReasoning("");
      })
      .catch((failure: unknown) => {
        if (!controller.signal.aborted) {
          setOptionsError(failure instanceof Error ? failure.message : String(failure));
        }
      });
    return () => controller.abort();
  }, []);

  async function send(): Promise<void> {
    const value = text.trim();
    if (value === "" || disabled) return;
    setSending(true);
    setError(null);
    try {
      await onSubmit(value, { steer: running && mode === "steer" });
      setText("");
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : String(failure));
    } finally {
      setSending(false);
    }
  }

  async function dispatch(command: string): Promise<boolean> {
    if (command.trim() === "" || disabled) return false;
    setError(null);
    try {
      await onSubmit(command, { steer: false });
      return true;
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : String(failure));
      return false;
    }
  }

  async function changeModel(modelId: string): Promise<void> {
    if (options === null || modelId === "" || disabled) return;
    const next = modelOption(options, modelId);
    const nextReasoning = next?.default_reasoning ?? null;
    if (await dispatch(modelSwitchCommand(modelId, nextReasoning))) {
      setModel(modelId);
      setReasoning(nextReasoning ?? "");
    }
  }

  async function changeReasoning(level: string): Promise<void> {
    if (level === "" || disabled) return;
    if (await dispatch(reasoningSwitchCommand(level))) {
      setReasoning(level);
    }
  }

  function submit(event: FormEvent): void {
    event.preventDefault();
    void send();
  }

  function keyDown(event: KeyboardEvent<HTMLTextAreaElement>): void {
    if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) {
      event.preventDefault();
      void send();
    }
  }

  return <form className="task-composer" onSubmit={submit}>
    <div className="task-composer-head">
      <label htmlFor="task-command">{running ? "Steer or queue the next message" : "What should Renoa do next?"}</label>
      {running && <div className="composer-delivery" role="group" aria-label="Delivery">
        <button type="button" aria-pressed={mode === "steer"} disabled={disabled} onClick={() => setMode("steer")} title="Join the running turn before its next model call">Steer now</button>
        <button type="button" aria-pressed={mode === "queue"} disabled={disabled} onClick={() => setMode("queue")} title="Run after the current turn ends">Queue next</button>
      </div>}
    </div>
    {options !== null
      ? <TaskModelPicker options={options} model={model} reasoning={reasoning} disabled={disabled}
        onModelChange={(value) => void changeModel(value)} onReasoningChange={(value) => void changeReasoning(value)} />
      : optionsError !== null && <p className="composer-options-note" role="status">Model controls are unavailable on this Host.</p>}
    <div className="composer-row">
      <textarea
        id="task-command"
        value={text}
        disabled={disabled}
        onChange={(event) => setText(event.target.value)}
        onKeyDown={keyDown}
        placeholder={running && mode === "steer" ? "Tell Renoa what to change now…" : "Continue with…"}
        rows={3}
      />
      <Button className="send-button" type="submit" disabled={disabled || text.trim() === ""} title={running && mode === "steer" ? "Steer now" : "Queue next"}>
        {running && mode === "steer" ? <ArrowClockwise data-icon="inline-start" /> : <PaperPlaneTilt data-icon="inline-start" />}
        <span className="sr-only">{running && mode === "steer" ? "Steer now" : "Send"}</span>
      </Button>
    </div>
    <p className="composer-hint">Enter to send · Shift+Enter for a new line{running ? ` · ${mode === "steer" ? "joins the running turn" : "runs after this turn"}` : ""}</p>
    {error && <p className="composer-error" role="alert">{error}</p>}
  </form>;
}
