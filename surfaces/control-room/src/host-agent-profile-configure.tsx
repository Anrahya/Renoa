import { Badge } from "@/components/ui/badge";
import { Separator } from "@/components/ui/separator";
import type { Agent, HostSnapshot } from "./host-contract";
import { agentHref, displayName } from "./host-presentation";
import { DiscordConnection } from "./host-discord-binding";
import type { Controls } from "./host-controls";
import { SavedAgentDefinition } from "./host-agent-definition";
import { AgentAppsSection } from "./host-agent-apps";
import { HeartbeatSettings } from "./host-heartbeat";
import { PartPalette, TonePill } from "./host-part-pill";

export function ProfileConfigure({ host, agent, controls }: { host: HostSnapshot; agent: Agent; controls?: Controls }) {
  const creator = host.agents.find(item => item.id === agent.created_by);
  return <div className="flex max-w-4xl flex-col gap-8">
    <div className="flex flex-col gap-2">
      <h2 className="text-xl font-medium">Configure</h2>
      <p className="text-muted-foreground">The creation preset and capabilities this agent uses.</p>
      <PartPalette />
    </div>
    <section className="profile-settings-section" aria-labelledby="profile-foundation">
      <div>
        <h3 id="profile-foundation" className="font-medium">Identity</h3>
        <p className="mt-1 text-muted-foreground">Identity and core setup</p>
        <div className="mt-3"><TonePill part="profile">Profile</TonePill></div>
      </div>
      <div className="flex min-w-0 flex-col gap-5">
        <dl className="grid grid-cols-2 gap-5">
          <div><dt className="text-xs text-muted-foreground">Name</dt><dd className="mt-1 break-words">{displayName(agent.name)}</dd></div>
          <div><dt className="text-xs text-muted-foreground">Preset</dt><dd className="mt-1 break-words">{agent.preset_id ?? "None"}</dd></div>
        </dl>
        <div className="flex flex-col gap-2">
          <h4 className="flex flex-wrap items-center gap-2 text-sm font-medium">Model &amp; instructions <TonePill part="model">Model</TonePill></h4>
          {controls && !controls.preview ? <SavedAgentDefinition agentId={agent.id} controls={controls} /> : <p className="text-sm text-muted-foreground">Open the live Host to read the saved model, instructions, and machine access.</p>}
        </div>
        <div className="flex flex-wrap items-center gap-2 text-sm text-muted-foreground">
          <TonePill part="context">Context</TonePill><span>Discord and conversations keep this agent’s context.</span>
        </div>
      </div>
    </section>
    <Separator />
    {controls && <><DiscordConnection agentId={agent.id} controls={controls} /><Separator /></>}
    <AgentAppsSection host={host} agent={agent} controls={controls} />
    <Separator />
    <section className="profile-settings-section" aria-labelledby="profile-skills">
      <div>
        <h3 id="profile-skills" className="font-medium">Skills</h3>
        <p className="mt-1 text-muted-foreground">Reusable methods and instructions</p>
        <div className="mt-3"><TonePill part="skills">Skills</TonePill></div>
      </div>
      <p className="text-sm text-muted-foreground">The Host lists installed skills, but does not report which ones are assigned to this agent.</p>
    </section>
    {controls && <><Separator /><HeartbeatSettings agentId={agent.id} controls={controls} /></>}
    <Separator />
    <details className="text-sm"><summary className="font-medium">Identity &amp; ownership</summary><dl className="mt-5 grid gap-5 sm:grid-cols-2">
      <div><dt className="text-xs text-muted-foreground">Agent ID</dt><dd className="mt-1"><code>{agent.id}</code></dd></div>
      <div><dt className="text-xs text-muted-foreground">Host ID</dt><dd className="mt-1"><code>{host.host_id}</code></dd></div>
      {creator && <div><dt className="text-xs text-muted-foreground">Created by</dt><dd className="mt-1"><a className="underline underline-offset-4" href={agentHref(creator.id)}>{displayName(creator.name)}</a></dd></div>}
    </dl></details>
    <div className="flex flex-wrap items-center gap-2"><Badge variant="outline">Agent configuration</Badge></div>
  </div>;
}
