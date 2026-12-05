import { fetcher } from "../utils/fetcher";

export type PoolSample = { at: number; entries: number };
export type PoolRes = {
  entries: number;
  limit: number;
  blocks: number;
  blocksTotal: number;
  now: number;
  samples: PoolSample[];
  groups: { id: string; entries: number }[];
};

export const pool = $state({ data: null as PoolRes | null });

export async function fetchPool() {
  try {
    pool.data = await fetcher.get<PoolRes>("/system/pool", { quiet: true });
  } catch (error) {
    console.error("Failed to read the pool:", error);
  }
}
