import { useCallback, useEffect, useMemo, useState, type ReactNode } from "react";
import {
  ArrowClockwise, ArrowSquareOut, CirclesThree, Cube, House, MagnifyingGlass, Moon, Plugs, QrCode,
  SignOut, Stack, Sun,
} from "@phosphor-icons/react";
import type { TaskSummary } from "@renoa/rcp-client/browser";
import type { HostLiveApp, HostSite } from "./host-artifacts-client";
import type { PreviewArtifact } from "./artifact-model";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Separator } from "@/components/ui/separator";
import { TooltipProvider } from "@/components/ui/tooltip";
import { Sidebar, SidebarContent, SidebarFooter, SidebarGroup, SidebarGroupLabel, SidebarHeader,
  SidebarInset, SidebarMenu, SidebarMenuBadge, SidebarMenuButton, SidebarMenuItem,
  SidebarProvider, SidebarTrigger, useSidebar } from "@/components/ui/sidebar";
import { useSavedPreviewConfiguration } from "./agent-work-preview/configuration-state";
import { portraitForAgent } from "./host-identity";
import { PairPhoneSheet } from "./host-pair-phone";
import type { HostRoute, HostView } from "./host-navigation";
import type { HostSnapshot } from "./host-contract";
import { agentHref, displayName, isEarlier, timestamp } from "./host-presentation";
import type { useHost } from "./use-host";
import { AgentPresence } from "./host-presence";
import { CommandPalette, buildHostPaletteItems, buildTaskPaletteItems, isPaletteShortcut } from "./host-command-palette";
import { themeName, useTheme } from "./theme";
import "./styles/design-system.css";
import "./styles/host-unified.css";

type HostStatus = ReturnType<typeof useHost>["status"];

export const shellDestinations: readonly { readonly view: HostView; readonly label: string; readonly icon: typeof House }[] = [
  { view: "home", label: "Home", icon: House },
  { view: "agents", label: "Agents", icon: CirclesThree },
  { view: "work", label: "Work", icon: Stack },
  { view: "library", label: "Connections", icon: Plugs },
  { view: "overview", label: "System", icon: Cube },
];

export interface HostShellProps {
  readonly route: HostRoute;
  readonly snapshot: HostSnapshot | null;
  readonly status: HostStatus;
  readonly preview: boolean;
  readonly designPreview?: boolean;
  readonly receivedAt: number | null;
  readonly refresh: () => void;
  readonly logout: () => void;
  readonly children: ReactNode;
  readonly navigationHref?: (view: HostView) => string;
  readonly taskPalette?: {
    readonly tasks: readonly TaskSummary[];
    readonly onSelectTask: (taskId: string) => void;
    readonly onNewTask?: () => void;
    readonly artifacts?: readonly PreviewArtifact[];
    readonly onPreviewArtifact?: ((id: string) => void) | undefined;
  };
  readonly onNewTask?: () => void;
  readonly onRunAutomation?: ((automationId: string) => void) | undefined;
  readonly hostArtifacts?: {
    readonly sites: readonly HostSite[] | null;
    readonly apps: readonly HostLiveApp[] | null;
  };
  readonly onPreviewArtifact?: ((id: string) => void) | undefined;
  readonly onAddNetworkSecret?: (() => void) | undefined;
}

export function HostShell({
  route, snapshot, status, preview, designPreview = false, receivedAt, refresh, logout, children,
  navigationHref = (view) => `#${view}`, taskPalette, onNewTask, onRunAutomation,
  hostArtifacts, onPreviewArtifact, onAddNetworkSecret,
}: HostShellProps) {
  const savedConfiguration = useSavedPreviewConfiguration();
  const { theme, toggle } = useTheme();
  const [paletteOpen, setPaletteOpen] = useState(false);
  const agent = snapshot?.agents.find(candidate => candidate.id === route.agent);
  const name = agent ? designPreview ? savedConfiguration(agent.id, displayName(agent.name)).name : agent.name : undefined;
  const label = shellDestinations.find(item => item.view === route.view)?.label ?? "Home";

  useEffect(() => {
    const listener = (event: KeyboardEvent) => {
      if (!isPaletteShortcut(event)) return;
      event.preventDefault();
      setPaletteOpen((open) => !open);
    };
    window.addEventListener("keydown", listener);
    return () => window.removeEventListener("keydown", listener);
  }, []);

  const go = useCallback((href: string) => {
    if (typeof window === "undefined") return;
    if (href.startsWith("/")) window.location.href = href;
    else window.location.hash = href.replace(/^#/, "");
  }, []);
  const paletteItems = useMemo(() => snapshot !== null
    ? buildHostPaletteItems({
      snapshot, theme, navigate: go, toggleTheme: toggle, onNewTask, onRunAutomation,
      artifacts: hostArtifacts ?? null, onPreviewArtifact, onAddNetworkSecret,
    })
    : buildTaskPaletteItems({
      tasks: taskPalette?.tasks ?? [], theme, toggleTheme: toggle,
      selectTask: taskPalette?.onSelectTask ?? (() => undefined),
      onOpenView: (view) => go(navigationHref(view)),
      onNewTask: taskPalette?.onNewTask ?? onNewTask,
      artifacts: taskPalette?.artifacts,
      onPreviewArtifact: taskPalette?.onPreviewArtifact,
    }), [snapshot, theme, go, toggle, onNewTask, onRunAutomation, hostArtifacts, onPreviewArtifact, onAddNetworkSecret, taskPalette, navigationHref]);

  return <div className={`renoa-ui min-h-svh ${theme === "dark" ? "dark" : ""}`.trim()} data-theme={theme}>
    <a className="sr-only focus:not-sr-only focus:fixed focus:top-3 focus:left-3 focus:z-50 focus:rounded-md focus:bg-background focus:p-3" href="#host-main" onClick={event => {
      event.preventDefault();
      const main = document.getElementById("host-main");
      if (main) { main.tabIndex = -1; main.focus(); }
    }}>Skip to content</a>
    <TooltipProvider><SidebarProvider>
      <HostSidebar {...{ route, snapshot, status, preview, designPreview, receivedAt, logout, navigationHref }} />
      <SidebarInset className="min-w-0">
        <header className="host-topbar sticky top-0 z-20 flex h-14 shrink-0 items-center gap-3 border-b bg-background px-4 md:px-6">
          <SidebarTrigger />
          <Separator orientation="vertical" className="h-4 self-center" />
          <nav aria-label="Breadcrumb" className="flex min-w-0 items-center gap-2 text-sm">
            {name ? <><a className="text-muted-foreground hover:text-foreground" href={navigationHref("agents")}>Agents</a><span className="text-muted-foreground">/</span><span className="truncate">{displayName(name)}</span></> : <span>{label}</span>}
          </nav>
          <div className="ml-auto flex shrink-0 items-center gap-2">
            <button className="host-command-trigger" type="button" aria-label="Search or run a command" title="Search or run a command (⌘K)" onClick={() => setPaletteOpen(true)}>
              <MagnifyingGlass size={16} aria-hidden="true" />
              <span className="hidden lg:inline">Search or run a command</span>
              <kbd>⌘K</kbd>
            </button>
            <button className="host-theme-toggle" type="button" aria-label={`Switch to ${themeName(theme === "dark" ? "light" : "dark")} theme`} title={`Current theme: ${themeName(theme)}`} onClick={toggle}>
              {theme === "dark" ? <Sun size={17} aria-hidden="true" /> : <Moon size={17} aria-hidden="true" />}
              <span className="hidden xl:inline">{themeName(theme)}</span>
            </button>
            <Badge variant="outline">{designPreview ? "Design preview" : preview ? "Read-only preview" : status === "connected" ? "Host connected" : "Reconnecting"}</Badge>
            {!preview && <Button variant="ghost" size="icon" aria-label="Refresh Host" title="Refresh Host" onClick={refresh}><ArrowClockwise /></Button>}
          </div>
        </header>
        {children}
      </SidebarInset>
    </SidebarProvider></TooltipProvider>
    <CommandPalette open={paletteOpen} items={paletteItems} onClose={() => setPaletteOpen(false)} />
  </div>;
}

function HostSidebar({ route, snapshot, status, preview, designPreview, receivedAt, logout, navigationHref }: {
  route: HostRoute; snapshot: HostSnapshot | null; status: HostStatus; preview: boolean; designPreview: boolean;
  receivedAt: number | null; logout: () => void; navigationHref: (view: HostView) => string;
}) {
  const savedConfiguration = useSavedPreviewConfiguration();
  const nameFor = (id: string, name: string) => designPreview ? savedConfiguration(id, displayName(name)).name : displayName(name);
  const { setOpenMobile } = useSidebar();
  const [pairOpen, setPairOpen] = useState(false);
  const agents = snapshot?.agents.filter(agent => !isEarlier(agent)) ?? [];
  useEffect(() => { setOpenMobile(false); }, [route.view, route.agent, setOpenMobile]);
  return <Sidebar collapsible="icon">
    <SidebarHeader className="p-3">
      <SidebarMenu><SidebarMenuItem><SidebarMenuButton size="lg" asChild tooltip="Renoa home">
        <a href="/" aria-label="Renoa home"><CirclesThree weight="fill" /><span className="flex flex-col gap-0.5"><strong className="font-semibold">renoa</strong><span className="text-xs text-muted-foreground">Cloud Host</span></span></a>
      </SidebarMenuButton></SidebarMenuItem></SidebarMenu>
    </SidebarHeader>
    <SidebarContent>
      <SidebarGroup>
        <SidebarGroupLabel>Workspace</SidebarGroupLabel>
        <nav aria-label="Host navigation"><SidebarMenu>
          {shellDestinations.map(({ view, label, icon: Icon }) => <SidebarMenuItem key={view}>
            <SidebarMenuButton asChild isActive={route.view === view} tooltip={label}>
              <a href={navigationHref(view)} aria-current={route.view === view ? "page" : undefined} onClick={() => setOpenMobile(false)}><Icon /><span>{label}</span></a>
            </SidebarMenuButton>
            {view === "agents" && agents.length > 0 && <SidebarMenuBadge>{agents.length}</SidebarMenuBadge>}
          </SidebarMenuItem>)}
        </SidebarMenu></nav>
      </SidebarGroup>
      {snapshot !== null && agents.length > 0 && <SidebarGroup>
        <SidebarGroupLabel>Agents</SidebarGroupLabel>
        <SidebarMenu>{agents.map(agent => <SidebarMenuItem key={agent.id}>
          <SidebarMenuButton asChild tooltip={nameFor(agent.id, agent.name)} isActive={route.agent === agent.id}>
            <a href={agentHref(agent.id)} onClick={() => setOpenMobile(false)}>
              <img className="size-5 rounded-full object-contain" src={portraitForAgent(agent.id, agent.name)} alt="" />
              <span className="truncate">{nameFor(agent.id, agent.name)}</span>
              <AgentPresence host={snapshot} agent={agent} />
            </a>
          </SidebarMenuButton>
        </SidebarMenuItem>)}</SidebarMenu>
      </SidebarGroup>}
    </SidebarContent>
    <SidebarFooter className="p-3">
      <SidebarMenu>
        <SidebarMenuItem><SidebarMenuButton asChild tooltip="Renoa home"><a href="/"><House /><span>Renoa home</span><ArrowSquareOut className="ml-auto" /></a></SidebarMenuButton></SidebarMenuItem>
        {!preview && <SidebarMenuItem><SidebarMenuButton onClick={() => setPairOpen(true)} tooltip="Pair phone"><QrCode /><span>Pair phone</span></SidebarMenuButton></SidebarMenuItem>}
        {!preview && <SidebarMenuItem><SidebarMenuButton onClick={logout} tooltip="Sign out"><SignOut /><span>Sign out</span></SidebarMenuButton></SidebarMenuItem>}
      </SidebarMenu>
      <PairPhoneSheet open={pairOpen} onOpenChange={setPairOpen} />
      <Separator />
      <div className="flex flex-col gap-1 px-2 py-2 text-xs text-muted-foreground group-data-[collapsible=icon]:hidden">
        <span>{designPreview ? "Example activity · 17 September" : preview ? "Saved observation" : status === "connected" ? "Connected to your Host" : "Showing saved records"}</span>
        {!designPreview && receivedAt !== null && <time dateTime={new Date(receivedAt).toISOString()}>{timestamp(receivedAt)}</time>}
        {snapshot !== null && <details><summary>Host identity</summary><code className="mt-2 block break-all">{snapshot.host_id}</code></details>}
      </div>
    </SidebarFooter>
  </Sidebar>;
}
