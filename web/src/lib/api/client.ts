import type { ApiError } from "./generated/ApiError";
import type { Health } from "./generated/Health";

/** An API failure carrying the server's stable error code. */
export class ApiFailure extends Error {
  constructor(readonly status: number, readonly code: string, message: string) {
    super(message);
  }
}

async function request<T>(path: string, init?: RequestInit): Promise<T> {
  const response = await fetch(`/api/v1${path}`, {
    credentials: "same-origin",
    headers: { Accept: "application/json" },
    ...init,
  });
  if (!response.ok) {
    let body: ApiError = { code: "http-error", message: response.statusText };
    try {
      body = (await response.json()) as ApiError;
    } catch {
      // Non-JSON bodies keep the generic code.
    }
    throw new ApiFailure(response.status, body.code, body.message);
  }
  return (await response.json()) as T;
}

export const api = {
  health: () => request<Health>("/health"),
};
