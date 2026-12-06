import { spawn } from "node:child_process";

function recall(prompt, cwd) {
  return new Promise((resolve) => {
    const proc = spawn(settings.bin, settings.args, { stdio: ["pipe", "pipe", "ignore"] });
    let body = "";
    proc.stdout.setEncoding("utf8");
    proc.stdout.on("data", (chunk) => { body += chunk; });
    proc.on("error", () => resolve(""));
    proc.stdin.on("error", () => resolve(""));
    proc.on("close", () => {
      try { resolve(JSON.parse(body).additionalContext || ""); }
      catch { resolve(""); }
    });
    proc.stdin.end(JSON.stringify({ prompt, cwd }));
  });
}

export const Canon = async ({ directory }) => {
  const prompts = new Map();
  return {
    "chat.message": async ({ sessionID }, { parts }) => {
      const prompt = parts.filter((part) => part.type === "text" && !part.synthetic)
        .map((part) => part.text).join("\n");
      prompts.set(sessionID, prompt);
      if (prompts.size > 256) prompts.delete(prompts.keys().next().value);
    },
    "experimental.chat.system.transform": async ({ sessionID }, output) => {
      const context = await recall(prompts.get(sessionID) || "", directory);
      if (context) output.system.push(context);
    },
  };
};
