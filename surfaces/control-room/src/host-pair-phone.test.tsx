import { describe, expect, it } from "vitest";
import { qrModulesToPath } from "./host-pair-phone";

describe("qrModulesToPath", () => {
  it("builds SVG rectangles for dark modules offset by the quiet zone", () => {
    const path = qrModulesToPath({ size: 2, rows: ["10", "01"] }, 4);
    expect(path).toBe("M4 4h1v1h-1zM5 5h1v1h-1z");
  });
});
