export type AgentSection = "overview" | "configure" | "activity" | "identity" | "work" | "connections" | "automations";
export type HostView = "home" | "overview" | "agents" | "work" | "library";
export type HostRoute = { view: HostView; agent: string | null; section: AgentSection; execution?: string; workAgent?: string; tab?: "plugins" | "accounts" | "secrets" };
export function hostRoute(hash: string): HostRoute {
  const [view, id, section, run] = hash.replace(/^#/, "").split("/");
  if (view === "agent" && id) {
    let agent: string;
    try { agent = decodeURIComponent(id); } catch { return { view: "agents", agent: null, section: "work" }; }
    if (section === "activity" && run) {
      try { return { view: "agents", agent, section: "activity", execution: decodeURIComponent(run) }; } catch { return { view: "agents", agent, section: "activity" }; }
    }
    return { view: "agents", agent, section: section === "configure" || section === "activity" || section === "identity" || section === "work" || section === "connections" || section === "automations" ? section : "overview" };
  }
  if (view === "work" && id && section) {
    try { return { view: "work", agent: null, section: "work", workAgent: decodeURIComponent(id), execution: decodeURIComponent(section) }; } catch { return { view: "work", agent: null, section: "work" }; }
  }
  if (view === "library" || view === "connections") return { view: "library", agent: null, section: "work", tab: id === "accounts" ? "accounts" : id === "secrets" ? "secrets" : "plugins" };
  if (view === "home" || view === "" || view === undefined) return { view: "home", agent: null, section: "work" };
  if (view === "overview" || view === "system") return { view: "overview", agent: null, section: "work" };
  return { view: view === "agents" || view === "work" ? view : "home", agent: null, section: "work" };
}

export type AgentPage = "overview" | "configure" | "automations" | "activity";
export function agentPage(section: AgentSection): AgentPage {
  if (section === "identity" || section === "connections") return "configure";
  if (section === "work") return "activity";
  return section;
}
