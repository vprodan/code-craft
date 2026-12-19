// Run with Bun after building. Exercise the real OMP CLI with a local model fixture.
import { strict as assert } from "node:assert";
import { mkdirSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const root = resolve(import.meta.dir, "..");
const tmp = mkdtempSync(join(tmpdir(), "craft-omp-"));
const cwd = join(tmp, "project");
const env = {
  HOME: tmp,
  PATH: process.env.PATH,
  CODE_CRAFT_STATE_DIR: join(tmp, "state"),
  CODE_CRAFT_DROP_DIR: join(tmp, "drop"),
};
const requests: string[] = [];
const server = Bun.serve({
  hostname: "127.0.0.1",
  port: 0,
  async fetch(req) {
    if (!req.url.endsWith("/chat/completions")) return new Response(null, { status: 404 });
    const body = await req.text();
    // OMP also sends endpoint discovery probes.
    const n = body.includes("Craft fixture task") ? requests.push(body) : 0;
    const command =
      n === 1
        ? "echo x=2 > src.py"
        : n === 3
          ? `sh '${root}/plugins/code-craft/skills/review-own-diff/scripts/change-facts'`
          : null;
    const delta = command
      ? {
          tool_calls: [
            {
              index: 0,
              id: "call_" + n,
              type: "function",
              function: { name: "bash", arguments: JSON.stringify({ command }) },
            },
          ],
        }
      : { content: "Done." };
    function chunk(part: object, finish_reason: string | null) {
      return (
        "data: " +
        JSON.stringify({
          id: "chatcmpl-fixture",
          object: "chat.completion.chunk",
          model: "fixture",
          created: 1,
          choices: [{ index: 0, delta: part, finish_reason }],
        }) +
        "\n\n"
      );
    }
    return new Response(
      chunk({ role: "assistant", ...delta }, null) +
        chunk({}, command ? "tool_calls" : "stop") +
        "data: [DONE]\n\n",
      { headers: { "Content-Type": "text/event-stream" } },
    );
  },
});

async function omp(...args: string[]) {
  const child = Bun.spawn(["omp", ...args], { env, cwd, stdout: "inherit", stderr: "inherit" });
  assert.equal(await child.exited, 0);
}

try {
  mkdirSync(cwd);
  await Bun.write(join(cwd, "src.py"), "x=1\n");
  await Bun.write(
    join(tmp, ".omp/agent/models.yml"),
    JSON.stringify({
      providers: {
        fixture: {
          baseUrl: server.url + "v1",
          api: "openai-completions",
          apiKey: "fixture",
          models: [{ id: "fixture", name: "Fixture", contextWindow: 65536, maxTokens: 4096 }],
        },
      },
    }),
  );
  await omp("plugin", "link", root);
  await omp(
    "--offline",
    "--no-session",
    "--model",
    "fixture/fixture",
    "--max-time",
    "25",
    "-p",
    "Craft fixture task",
  );
  assert.equal(requests.length, 4);
  for (const request of requests)
    assert.equal(request.split("# Code Craft working rules").length, 2);
  assert.match(requests[2], /Code Craft check.*src.py.*review-own-diff\/SKILL.md/);
  assert.match(JSON.stringify(JSON.parse(requests[3]).messages.at(-1)), /1 file changed/);
} finally {
  server.stop(true);
  rmSync(tmp, { recursive: true, force: true });
}
