export const TAILSCALE_PROXY_TOKEN = "__tailscale__";

export type CoordRequestInit = RequestInit & {
  token?: string;
};

export class CoordApiError extends Error {
  readonly status: number;
  readonly code?: string;

  constructor(status: number, message: string, code?: string) {
    super(message);
    this.name = "CoordApiError";
    this.status = status;
    this.code = code;
  }
}

export function buildAuthHeaders(token?: string): Record<string, string> {
  return token && token !== TAILSCALE_PROXY_TOKEN ? { Authorization: "Bearer " + token } : {};
}

export function normalizeCoordApiUrl(url: string): string {
  if (url.startsWith("/api/")) {
    return `.${url}`;
  }
  return url;
}

export async function coordFetch<T>(url: string, options: CoordRequestInit = {}): Promise<T> {
  const { token, headers: rawHeaders, ...rest } = options;
  const headers = new Headers(rawHeaders);
  for (const [key, value] of Object.entries(buildAuthHeaders(token))) {
    if (!headers.has(key)) {
      headers.set(key, value);
    }
  }
  if (!headers.has("Content-Type")) {
    headers.set("Content-Type", "application/json");
  }

  const response = await fetch(normalizeCoordApiUrl(url), {
    ...rest,
    headers,
    cache: rest.cache ?? "no-store",
    redirect: rest.redirect ?? "error",
  });

  if (!response.ok) {
    let detail = "";
    let code: string | undefined;
    try {
      const payload = (await response.json()) as { error?: string; message?: string };
      code = payload.error;
      detail = payload.error || payload.message || "";
    } catch {
      // Ignore non-JSON error body
    }
    if (response.status === 401) {
      throw new CoordApiError(401, "Owner key required", code);
    }
    throw new CoordApiError(response.status, detail || `Request failed (${response.status}).`, code);
  }

  if (response.status === 204) {
    return undefined as T;
  }
  return (await response.json()) as T;
}
