import { NativeSelect, NativeSelectOption } from "@/components/ui/native-select";
import type { CreationOptions, ModelOption } from "./agent-onboarding-client";

export function modelSwitchCommand(modelId: string, reasoning: string | null | undefined): string {
  const trimmed = reasoning?.trim() ?? "";
  return trimmed === "" ? `/model ${modelId}` : `/model ${modelId} ${trimmed}`;
}

export function reasoningSwitchCommand(level: string): string {
  return `/reasoning ${level.trim()}`;
}

export function modelOption(options: CreationOptions, modelId: string): ModelOption | undefined {
  return options.models.find((item) => `${item.provider}/${item.model}` === modelId);
}

export function TaskModelPicker({ options, model, reasoning, disabled, onModelChange, onReasoningChange }: {
  readonly options: CreationOptions;
  readonly model: string;
  readonly reasoning: string;
  readonly disabled: boolean;
  readonly onModelChange: (modelId: string) => void;
  readonly onReasoningChange: (level: string) => void;
}) {
  const selected = modelOption(options, model);
  return <div className="composer-picker" role="group" aria-label="Switch model and reasoning">
    <label className="composer-field">
      <span>Switch model</span>
      <NativeSelect value={model} disabled={disabled} aria-label="Switch model" onChange={(event) => onModelChange(event.target.value)}>
        <NativeSelectOption value="" disabled>Switch model…</NativeSelectOption>
        {options.models.map((item) => <NativeSelectOption key={`${item.provider}/${item.model}`} value={`${item.provider}/${item.model}`}>
          {item.name} · {item.provider}
        </NativeSelectOption>)}
      </NativeSelect>
    </label>
    <label className="composer-field">
      <span>Switch reasoning</span>
      <NativeSelect value={reasoning} disabled={disabled || selected === undefined} aria-label="Switch reasoning" onChange={(event) => onReasoningChange(event.target.value)}>
        <NativeSelectOption value="" disabled>Switch reasoning…</NativeSelectOption>
        {selected?.reasoning_levels.map((level) => <NativeSelectOption key={level} value={level}>{level}</NativeSelectOption>)}
      </NativeSelect>
    </label>
  </div>;
}
