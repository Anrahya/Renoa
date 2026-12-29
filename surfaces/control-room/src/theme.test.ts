import { describe, expect, it, vi } from "vitest";
import {
  THEME_STORAGE_KEY, applyTheme, normalizeTheme, readTheme, resolveTheme, toggleTheme, writeTheme,
} from "./theme";

function storage(initial: Record<string, string> = {}) {
  const values = new Map(Object.entries(initial));
  return {
    getItem: (key: string) => values.get(key) ?? null,
    setItem: (key: string, value: string) => { values.set(key, value); },
  };
}

describe("Paper and Graphite themes", () => {
  it("persists the selected theme and normalizes names", () => {
    const store = storage();
    expect(normalizeTheme("paper")).toBe("light");
    expect(normalizeTheme("graphite")).toBe("dark");
    expect(normalizeTheme("neon")).toBeNull();
    expect(readTheme(store)).toBe("light");
    writeTheme("dark", store);
    expect(store.getItem(THEME_STORAGE_KEY)).toBe("dark");
    expect(readTheme(store)).toBe("dark");
    expect(toggleTheme("dark")).toBe("light");
    expect(toggleTheme("light")).toBe("dark");
  });

  it("falls back to prefers-color-scheme when nothing is stored", () => {
    expect(resolveTheme(null, true)).toBe("dark");
    expect(resolveTheme(null, false)).toBe("light");
    expect(resolveTheme("paper", true)).toBe("light");
    vi.stubGlobal("window", { matchMedia: () => ({ matches: true }) });
    expect(readTheme(storage())).toBe("dark");
    vi.unstubAllGlobals();
  });

  it("applies data-theme and the dark class to the document root", () => {
    const classes = new Set<string>();
    const root = { dataset: {} as Record<string, string>, style: {} as Record<string, string>,
      classList: { toggle: (name: string, force: boolean) => { if (force) classes.add(name); else classes.delete(name); } } };
    vi.stubGlobal("document", { documentElement: root });
    applyTheme("dark");
    expect(root.dataset.theme).toBe("dark");
    expect(classes.has("dark")).toBe(true);
    expect(root.style.colorScheme).toBe("dark");
    applyTheme("light");
    expect(root.dataset.theme).toBe("light");
    expect(classes.has("dark")).toBe(false);
    vi.unstubAllGlobals();
  });
});
