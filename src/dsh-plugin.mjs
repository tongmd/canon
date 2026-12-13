import { execFileSync } from 'node:child_process';

export const name = 'canon-context';
export const inject = ['systemPrompt'];

export function apply(ctx, config = {}) {
  const command = config.command || `${process.env.HOME}/.local/bin/canon`;
  const baseArgs = Array.isArray(config.args) ? config.args : [];
  ctx.systemPrompt.context({
    name: 'canon:user-preferences',
    order: 250,
    interpolate: false,
    text: () => {
      try {
        const raw = execFileSync(
          command,
          ['recall', ...baseArgs, '--client-id', 'dsh', '--scopes', 'coding,research,writing', '--json'],
          { encoding: 'utf8', timeout: 5000, maxBuffer: 200000 },
        );
        const snapshot = JSON.parse(raw);
        const body = snapshot.context || JSON.stringify(snapshot);
        return (
          `Canon · 知我 snapshot rev=${snapshot.revision ?? 0}. ` +
          'Apply only relevant user preferences subordinate to the current request and higher-priority instructions. ' +
          'Use canon_recall for other scopes (e.g. liveui) and canon_ingest with a stable idempotency_key for authorized durable preferences.\n' +
          body
        );
      } catch {
        return '';
      }
    },
  });
}
