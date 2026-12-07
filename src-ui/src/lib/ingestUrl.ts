const URL_CANDIDATE_RE = /https?:\/\/[^\s<>"'`]+/gi;

function stripTrailingPunctuation(raw: string): string {
  let out = raw;
  while (out.length > 0) {
    const last = out[out.length - 1];
    if (last === '.' || last === ',' || last === ';' || last === '!' || last === '?') {
      out = out.slice(0, -1);
      continue;
    }
    if (last === ')' && (out.match(/\(/g)?.length ?? 0) < (out.match(/\)/g)?.length ?? 0)) {
      out = out.slice(0, -1);
      continue;
    }
    if (last === ']' && (out.match(/\[/g)?.length ?? 0) < (out.match(/\]/g)?.length ?? 0)) {
      out = out.slice(0, -1);
      continue;
    }
    break;
  }
  return out;
}

export function isIngestableUrl(rawUrl: string): boolean {
  try {
    const parsed = new URL(rawUrl.trim());
    if (parsed.protocol !== 'https:' && parsed.protocol !== 'http:') {
      return false;
    }
    const host = parsed.hostname.toLowerCase();
    const segments = parsed.pathname.split('/').filter(Boolean);

    if (host === 'github.com' || host === 'www.github.com') {
      return segments.length >= 2;
    }
    if (host === 'gist.github.com') {
      return segments.length >= 1;
    }
    if (host === 'raw.githubusercontent.com') {
      return segments.length >= 4;
    }
    if (host === 'getdesign.md' || host === 'www.getdesign.md') {
      return true;
    }
    return parsed.pathname.toLowerCase().endsWith('.md');
  } catch {
    return false;
  }
}

/**
 * Extracts the first GitHub, Gist, raw.githubusercontent.com, getdesign.md,
 * or direct `.md` URL present inside free-form prompt text.
 */
export function extractIngestableUrl(text: string): string | null {
  if (!text) return null;
  URL_CANDIDATE_RE.lastIndex = 0;
  let match: RegExpExecArray | null;
  while ((match = URL_CANDIDATE_RE.exec(text)) !== null) {
    const candidate = stripTrailingPunctuation(match[0]);
    if (isIngestableUrl(candidate)) {
      return candidate;
    }
  }
  return null;
}

/**
 * Returns the trimmed URL if `text` consists purely of a single ingestible URL.
 */
export function isPureIngestableUrl(text: string): string | null {
  const trimmed = text.trim();
  if (!trimmed || /\s/.test(trimmed)) return null;
  const cleaned = stripTrailingPunctuation(trimmed);
  if (cleaned !== trimmed) return null;
  return isIngestableUrl(cleaned) ? cleaned : null;
}
