import { t } from "../../data/locale.svelte";

import type { StrategiesRes, StrategyFile, StrategyFilesRes, StrategyRow } from "../../types";
import { fetcher, HttpError } from "../../utils/fetcher";
import { fileReason, refusalReason } from "./strategies";

export const strategies = $state({
  rows: [] as StrategyRow[],
  running: false,
  loaded: false,
  failed: false,
});

export const strategyFiles = $state({
  list: [] as StrategyFile[],
  loaded: false,
  failed: false,
  watched: false,
});

const FILE_MAX = 8192;

let pending: Promise<void> | null = null;
let queued: Promise<void> | null = null;
let filesWanted = false;
let rowMisses = 0;
let fileMisses = 0;

export const ownRows = () =>
  strategies.rows
    .filter((row) => row.kind === "user")
    .map((row) => `${row.name}/${row.code ?? ""}`)
    .join("\n");

async function fetchRows(asked: boolean): Promise<void> {
  try {
    const answer = await fetcher.get<StrategiesRes>("/strategies", { quiet: true });
    strategies.rows = answer.strategies ?? [];
    strategies.running = answer.running === true;
    strategies.loaded = true;
    strategies.failed = false;
    rowMisses = 0;
  } catch {
    strategies.failed = ++rowMisses > 1 || asked || !strategies.loaded;
  }
}

async function fetchFiles(asked: boolean): Promise<void> {
  try {
    const answer = await fetcher.get<StrategyFilesRes>("/strategy-files", { quiet: true });
    strategyFiles.list = answer.files ?? [];
    strategyFiles.loaded = true;
    strategyFiles.failed = false;
    fileMisses = 0;
  } catch {
    strategyFiles.failed = ++fileMisses > 1 || asked || !strategyFiles.loaded;
  }
}

async function fetchLists(): Promise<void> {
  const asked = filesWanted;
  const files = asked || strategyFiles.watched || fileMisses > 0;
  filesWanted = false;
  const before = ownRows();
  await Promise.all([fetchRows(asked), files && fetchFiles(asked)]);
  if (!files && strategyFiles.loaded && ownRows() !== before) await fetchFiles(asked);
}

function start(): Promise<void> {
  const run: Promise<void> = fetchLists().finally(() => {
    if (pending === run) pending = null;
  });
  pending = run;
  return run;
}

export function loadStrategies(force = false, files = false): Promise<void> {
  filesWanted ||= files;
  if (!pending) return strategies.loaded && !force ? Promise.resolve() : start();
  if (!force) return pending;
  queued ??= pending.then(() => {
    queued = null;
    return start();
  });
  return queued;
}

async function change(request: Promise<unknown>): Promise<void> {
  try {
    await request;
  } finally {
    await loadStrategies(true, true);
  }
}

export const addStrategies = (list: { name: string; text: string }[]) =>
  change(fetcher.post("/strategies", { strategies: list }, { quiet: true }));

export const removeStrategy = (name: string) =>
  change(fetcher.delete(`/strategies/${encodeURIComponent(name)}`, { quiet: true }));

export async function uploadStrategyFile(name: string, file: Blob): Promise<void> {
  if (file.size < 1 || file.size > FILE_MAX) {
    const error = `a file is 1 to ${FILE_MAX} bytes`;
    throw new HttpError(JSON.stringify({ error, code: "size", arg: String(file.size) }), 400);
  }
  const bytes = new Uint8Array(await file.arrayBuffer());
  const data = btoa(Array.from(bytes, (byte) => String.fromCharCode(byte)).join(""));
  await change(
    fetcher.put(`/strategy-files/${encodeURIComponent(name)}`, { data }, { quiet: true }),
  );
}

export const removeStrategyFile = (name: string) =>
  change(fetcher.delete(`/strategy-files/${encodeURIComponent(name)}`, { quiet: true }));

const worded = (reason: typeof refusalReason) => (error: unknown) =>
  error instanceof HttpError ? reason(error.message, t) : t("Request failed");

export const strategyFailure = worded(refusalReason);
export const fileFailure = worded(fileReason);
