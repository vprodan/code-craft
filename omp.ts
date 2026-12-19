import type { ExtensionAPI } from "@oh-my-pi/pi-coding-agent";
import { join } from "node:path";

const root = join(import.meta.dir, "plugins/code-craft");

// OMP opens the same skill files by path, without a Codex marketplace namespace.
function resolveSkills(text: string) {
  return text.replace(/code-craft:([a-z-]+)/g, (_, name) => join(root, "skills", name, "SKILL.md"));
}

async function hook(name: string, event: object) {
  const child = Bun.spawn([join(root, "bin/code-craft"), "hook", name], {
    env: { ...process.env, PLUGIN_ROOT: root },
    stdin: Buffer.from(JSON.stringify(event)),
    stdout: "pipe",
    stderr: "inherit",
  });
  const output = await new Response(child.stdout).text();
  if (await child.exited) throw new Error(`Code Craft failed to run ${name}`);
  return output.trim() ? JSON.parse(output) : {};
}

export default function codeCraft(pi: ExtensionAPI) {
  // OMP counts model turns. Code Craft tracks the entire user request.
  let turn: { session_id: string; turn_id: string; cwd: string } | undefined;

  let reviewPrompt: string | undefined;

  pi.on("before_agent_start", async (event, ctx) => {
    if (event.reason === "revive") return;
    // OMP prepares the hidden stop continuation like a fresh user prompt.
    const reviewing =
      event.prompt === reviewPrompt && turn?.session_id === ctx.sessionManager.getSessionId();
    if (ctx.agent.kind === "main" && !reviewing) {
      reviewPrompt = undefined;
      turn = {
        session_id: ctx.sessionManager.getSessionId(),
        turn_id: crypto.randomUUID(),
        cwd: ctx.cwd,
      };
      await hook("turn-start", turn);
    }
    const result = await hook("session-start", {});
    const rules = result.hookSpecificOutput?.additionalContext;
    if (rules) return { systemPrompt: [...event.systemPrompt, resolveSkills(rules)] };
  });

  pi.on("session_stop", async (event) => {
    if (!turn || turn.session_id !== event.session_id || event.stop_hook_active) return;
    const result = await hook("finish-check", turn);
    if (result.decision === "block") {
      reviewPrompt = resolveSkills(result.reason);
      return { decision: "block", reason: reviewPrompt };
    }
  });
}
