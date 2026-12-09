import { api } from "$lib/api/client";

import { t } from "../data/locale.svelte";

import { toast } from "./events";

// awgm: демон за прокси панели; вход — cookie панели, токен mt-c не нужен.
export const API_BASE = "/api/firc/v1";

export class HttpError extends Error {
  status: number;
  constructor(message: string, status: number) {
    super(message);
    this.name = "HttpError";
    this.status = status;
  }
}

type WriteListener = (method: string, url: string) => void;
const writeListeners = new Set<WriteListener>();

export function onWrite(listener: WriteListener): () => void {
  writeListeners.add(listener);
  return () => writeListeners.delete(listener);
}

export async function fetcher<T>(...args: any[]): Promise<T> {
  const url = args.shift();
  const options = args[0] || {};
  const method = String(options.method ?? "GET").toUpperCase();

  const quiet = options.quiet === true;
  delete options.quiet;

  if (args.length > 0) {
    args[0] = options;
  } else {
    args.push(options);
  }

  try {
    const res = await fetch(`${API_BASE}${url}`, ...args);

    if (res.status === 401) {
      api.notifyUnauthorized(); // awgm: истёкшая сессия — штатный выход панели
      throw new Error("Unauthorized");
    }

    if (!res.ok || res.status < 200 || res.status > 299) {
      const error = new HttpError(res.body ? await res.text() : res.statusText, res.status);
      throw error;
    }
    if (res.status === 204) return undefined as T;
    return (await res.json()) as T;
  } catch (e) {
    if ((e as Error)?.name === "AbortError") throw e;
    console.error("Fetch error:", e);

    if (!quiet && (e as Error).message !== "Unauthorized") {
      let errorMessage = t("Request failed");
      try {
        const resBody = JSON.parse((e as Error).message);
        if (resBody?.error) {
          errorMessage = `${errorMessage}: ${resBody.error}`;
        }
      } catch {}
      toast.error(errorMessage);
    }
    throw e;
  } finally {
    if (method !== "GET") for (const listener of writeListeners) listener(method, url);
  }
}

fetcher.get = <T>(url: string, opts: { quiet?: boolean; signal?: AbortSignal } = {}) =>
  fetcher<T>(url, {
    method: "GET",
    ...opts,
  });

fetcher.post = <T>(url: string, body: any, opts: { quiet?: boolean } = {}) =>
  fetcher<T>(url, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(body),
    ...opts,
  });

fetcher.put = <T>(url: string, body: any, opts: { quiet?: boolean } = {}) =>
  fetcher<T>(url, {
    method: "PUT",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(body),
    ...opts,
  });

fetcher.patch = <T>(url: string, body: any) =>
  fetcher<T>(url, {
    method: "PATCH",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(body),
  });

fetcher.delete = <T>(url: string, opts: { quiet?: boolean } = {}) =>
  fetcher<T>(url, {
    method: "DELETE",
    ...opts,
  });
