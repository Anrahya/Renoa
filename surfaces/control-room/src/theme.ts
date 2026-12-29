import { useCallback, useEffect, useState } from "react";

export type Theme = "light" | "dark";
export const THEME_STORAGE_KEY = "renoa.control-room.theme";

type ThemeStorage = Pick<Storage, "getItem" | "setItem">;

export function themeName(theme: Theme): "Paper" | "Graphite" {
  return theme === "dark" ? "Graphite" : "Paper";
}

export function normalizeTheme(value: unknown): Theme | null {
  if (value === "light" || value === "paper") return "light";
  if (value === "dark" || value === "graphite") return "dark";
  return null;
}

export function resolveTheme(stored: unknown, prefersDark: boolean): Theme {
  return normalizeTheme(stored) ?? (prefersDark ? "dark" : "light");
}

function defaultStorage(): ThemeStorage | null {
  try {
    return typeof localStorage === "undefined" ? null : localStorage;
  } catch {
    return null;
  }
}

function readStoredTheme(storage: ThemeStorage | null = defaultStorage()): Theme | null {
  if (storage === null) return null;
  try {
    return normalizeTheme(storage.getItem(THEME_STORAGE_KEY));
  } catch {
    return null;
  }
}

function prefersDarkTheme(): boolean {
  try {
    return typeof window !== "undefined" && typeof window.matchMedia === "function"
      ? window.matchMedia("(prefers-color-scheme: dark)").matches
      : false;
  } catch {
    return false;
  }
}

export function readTheme(storage: ThemeStorage | null = defaultStorage()): Theme {
  return resolveTheme(readStoredTheme(storage), prefersDarkTheme());
}

export function writeTheme(theme: Theme, storage: ThemeStorage | null = defaultStorage()): void {
  if (storage === null) return;
  try {
    storage.setItem(THEME_STORAGE_KEY, theme);
  } catch {
    // Persistence is a convenience; the applied theme remains usable for this page.
  }
}

export function applyTheme(theme: Theme): void {
  if (typeof document === "undefined") return;
  const root = document.documentElement;
  root.dataset.theme = theme;
  root.classList.toggle("dark", theme === "dark");
  root.style.colorScheme = theme;
}

export function toggleTheme(theme: Theme): Theme {
  return theme === "dark" ? "light" : "dark";
}

export function useTheme(): { theme: Theme; setTheme: (theme: Theme) => void; toggle: () => void } {
  const [theme, setThemeState] = useState<Theme>(() => readTheme());
  useEffect(() => {
    applyTheme(theme);
  }, [theme]);
  const setTheme = useCallback((next: Theme) => {
    applyTheme(next);
    writeTheme(next);
    setThemeState(next);
  }, []);
  const toggle = useCallback(() => {
    setThemeState((current) => {
      const next = toggleTheme(current);
      applyTheme(next);
      writeTheme(next);
      return next;
    });
  }, []);
  return { theme, setTheme, toggle };
}
