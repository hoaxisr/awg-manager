export type CatalogSource = { id: string; url: string; names: string[] };
export type CatalogProvider = { id: string; name: string };
export type Catalog = {
  generated: string;
  fetchedAt: number;
  stale: boolean;
  sources: CatalogSource[];
  providers?: CatalogProvider[];
};
export type CatalogRow = { name: string; source: string; url: string };
export type CatalogResult = { ok: true; data: Catalog } | { ok: false; error: string };
export type PresetProvider = { id: string; name: string; builtin: boolean };
export type PresetChoices = Record<string, boolean>;

export const isUrlText = (text: string): boolean => text.includes("://");

export const presetProviders = (index: Catalog): PresetProvider[] =>
  (index.providers ?? []).map((p) => ({
    id: p.id,
    name: p.name,
    builtin: index.sources.some((s) => s.id === p.id),
  }));

export function providerOn(choices: PresetChoices, p: PresetProvider): boolean {
  const choice = Object.hasOwn(choices, p.id) ? choices[p.id] : undefined;
  return typeof choice === "boolean"
    ? choice
    : p.builtin && (p.id === "sagernet" || p.id === "hoaxisr");
}

export function visibleSources(
  index: Catalog,
  files: Record<string, Catalog>,
  choices: PresetChoices,
): CatalogSource[] {
  const providers = presetProviders(index).filter((p) => providerOn(choices, p));
  const on = new Set(providers.filter((p) => p.builtin).map((p) => p.id));
  const out = index.sources.filter((s) => on.has(s.id));
  for (const p of providers) {
    const file = Object.hasOwn(files, p.id) ? files[p.id]?.sources : undefined;
    if (!p.builtin && Array.isArray(file)) out.push(...file);
  }
  return out;
}

export const wantedFiles = (index: Catalog, choices: PresetChoices): PresetProvider[] =>
  presetProviders(index).filter((p) => !p.builtin && providerOn(choices, p));

export function searchCatalog(
  cat: { sources: CatalogSource[] },
  query: string,
  cap = 50,
): { rows: CatalogRow[]; more: number } {
  const q = query.trim().toLowerCase();
  if (!q) return { rows: [], more: 0 };
  const hits: { rank: number; row: CatalogRow }[] = [];
  for (const s of cat.sources) {
    for (const name of s.names) {
      const n = name.toLowerCase();
      if (!n.includes(q)) continue;
      const rank = n === q ? 0 : n.startsWith(q) ? 1 : 2;
      hits.push({ rank, row: { name, source: s.id, url: s.url.replace("{}", () => name) } });
    }
  }
  hits.sort((a, b) => a.rank - b.rank || a.row.name.length - b.row.name.length);
  return { rows: hits.slice(0, cap).map((h) => h.row), more: Math.max(0, hits.length - cap) };
}

async function fetchCatalog(path: string): Promise<CatalogResult> {
  try {
    const { fetcher } = await import("../../utils/fetcher");
    const data = await fetcher.get<Catalog>(path, { quiet: true });
    return { ok: true, data };
  } catch (e) {
    let error = "";
    try {
      const body = JSON.parse((e as Error).message);
      if (typeof body?.error === "string" && body.error) error = body.error;
    } catch {}
    return { ok: false, error };
  }
}

let indexRequest: Promise<CatalogResult> | null = null;
let loaded: Catalog | null = null;

export const loadedCatalog = (): Catalog | null => loaded;

export function loadCatalog(): Promise<CatalogResult> {
  if (!indexRequest) {
    indexRequest = fetchCatalog("/groups/list/catalog");
    void indexRequest.then((r) => {
      if (r.ok) loaded = r.data;
      else indexRequest = null;
    });
  }
  return indexRequest;
}

export const loadProvider = (id: string): Promise<CatalogResult> =>
  fetchCatalog(`/groups/list/catalog?provider=${encodeURIComponent(id)}`);
