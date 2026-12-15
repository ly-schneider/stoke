import type { AiSettings } from "./api";

export function aiAccessIssue(ai: AiSettings): string | null {
  if (!ai.hasApiKey) return "Hinterlege einen OpenRouter-Schlüssel.";
  if (ai.apiKeyValid === false) return "Der OpenRouter-Schlüssel ist ungültig. Prüfe oder ersetze ihn.";
  if (ai.euOnly && ai.euAvailable === false) {
    return "Für diesen Schlüssel ist der EU-Zugang gesperrt. OpenRouter verlangt dafür Business oder Enterprise und einen für die EU freigegebenen Schlüssel.";
  }
  return null;
}
