import { describe, expect, it } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import type { CreationOptions } from "./agent-onboarding-client";
import {
  TaskModelPicker, modelSwitchCommand, reasoningSwitchCommand,
} from "./task-model-picker";

const options: CreationOptions = {
  native_tools: ["bash"],
  models: [
    { provider: "xai", model: "grok", name: "Grok", reasoning_levels: ["low", "high"], default_reasoning: "high" },
    { provider: "opencode-go", model: "deepseek", name: "DeepSeek", reasoning_levels: ["medium"], default_reasoning: "medium" },
  ],
  default_model: { provider: "xai", model: "grok", reasoning: "high" },
};

describe("task model and reasoning contract parity", () => {
  it("names the selectors as switches and offers only real reasoning levels", () => {
    const html = renderToStaticMarkup(<TaskModelPicker options={options} model="xai/grok" reasoning="high"
      disabled={false} onModelChange={() => undefined} onReasoningChange={() => undefined} />);
    expect(html).toContain("Switch model");
    expect(html).toContain("Switch reasoning");
    expect(html).toContain(">low</option>");
    expect(html).toContain(">high</option>");
    expect(html).not.toContain("Model default");
  });

  it("formats exact /model and /reasoning commands matching control.rs", () => {
    expect(modelSwitchCommand("xai/grok", "high")).toBe("/model xai/grok high");
    expect(modelSwitchCommand("xai/grok", null)).toBe("/model xai/grok");
    expect(modelSwitchCommand("xai/grok", "")).toBe("/model xai/grok");
    expect(reasoningSwitchCommand("medium")).toBe("/reasoning medium");
  });
});
