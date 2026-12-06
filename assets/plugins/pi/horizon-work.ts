// Horizon work extension for Pi.
//
// Horizon loads this file with `pi -e` only in the Pi panels that it starts
// with its own `pi` command. The extension sends the turn events of the panel
// to `horizon --agent-work-hook`, so the sidebar and a planned home restart
// (`horizon home restart --drain`) know when the agent works. When that command
// returns the restart notice of the home, the extension steers it into the
// running turn. Without the environment of a Horizon panel it does nothing.
//
// The events carry only identifiers: no prompt, tool argument or model output
// leaves Pi.
import { spawn } from "node:child_process";
import { randomUUID } from "node:crypto";

const HOOK_TIMEOUT_MS = 3000;
const MAX_OUTPUT_BYTES = 64 * 1024;
const NOTICE_TYPE = "horizon-restart-notice";

const SESSION_SOURCES: Record<string, string> = {
  startup: "startup",
  new: "clear",
  resume: "resume",
  fork: "resume",
  reload: "compact",
};

function runHook(executable: string, input: string): Promise<string> {
  return new Promise((resolve) => {
    let output = "";
    let child;
    try {
      child = spawn(executable, ["--agent-work-hook"], {
        stdio: ["pipe", "pipe", "ignore"],
        timeout: HOOK_TIMEOUT_MS,
      });
    } catch {
      resolve("");
      return;
    }
    child.stdout.setEncoding("utf8");
    child.stdout.on("data", (chunk: string) => {
      if (output.length < MAX_OUTPUT_BYTES) output += chunk;
    });
    child.on("error", () => resolve(""));
    child.on("close", () => resolve(output));
    child.stdin.on("error", () => {});
    child.stdin.end(input);
  });
}

function noticeOf(output: string): string | undefined {
  try {
    const context = JSON.parse(output)?.hookSpecificOutput?.additionalContext;
    return typeof context === "string" && context.length > 0 ? context : undefined;
  } catch {
    return undefined;
  }
}

export default function (pi: any) {
  const executable = process.env.HORIZON_WORK_EXECUTABLE;
  if (
    process.env.HORIZON_WORK_KIND !== "pi" ||
    !executable ||
    !process.env.HORIZON_WORK_ROOT ||
    !process.env.HORIZON_WORK_PANEL ||
    !process.env.HORIZON_WORK_OWNER
  ) {
    return;
  }
  let prompt: string | undefined;

  async function report(ctx: any, event: string, fields: Record<string, unknown> = {}) {
    const session = ctx.sessionManager.getSessionId();
    if (!session) return;
    const input = JSON.stringify({
      session_id: session,
      hook_event_name: event,
      cwd: ctx.cwd,
      transcript_path: ctx.sessionManager.getSessionFile() ?? ctx.cwd,
      ...fields,
    });
    const notice = noticeOf(await runHook(executable as string, input));
    if (notice) {
      // A steered message reaches the model before its next request. An idle
      // session keeps the message for its next turn and starts nothing.
      pi.sendMessage(
        { customType: NOTICE_TYPE, content: notice, display: true },
        { deliverAs: "steer", triggerTurn: !ctx.isIdle() },
      );
    }
  }

  pi.on("session_start", async (event: any, ctx: any) => {
    prompt = undefined;
    await report(ctx, "SessionStart", { source: SESSION_SOURCES[event.reason] ?? "startup" });
  });

  pi.on("agent_start", async (_event: any, ctx: any) => {
    if (prompt) return;
    prompt = randomUUID();
    await report(ctx, "UserPromptSubmit", { prompt_id: prompt });
  });

  pi.on("tool_execution_end", async (event: any, ctx: any) => {
    if (!prompt) return;
    await report(ctx, "PostToolUse", {
      prompt_id: prompt,
      tool_name: event.toolName,
      tool_use_id: event.toolCallId,
    });
  });

  pi.on("agent_settled", async (event: any, ctx: any) => {
    if (!prompt) return;
    const finished = prompt;
    prompt = undefined;
    await report(ctx, event.aborted ? "Interrupt" : "Stop", { prompt_id: finished });
  });

  pi.on("session_shutdown", async (event: any, ctx: any) => {
    if (event.reason !== "quit") return;
    prompt = undefined;
    await report(ctx, "SessionEnd", { reason: "prompt_input_exit" });
  });
}
