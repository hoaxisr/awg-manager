import type { Host } from "../utils/device-picker";
import { fetcher } from "../utils/fetcher";

export type { Host };

export type PeerName = { ip: string; name: string };

export const hosts = $state({
  list: [] as Host[],
  peers: [] as PeerName[],
  loaded: false,
});

export async function fetchHosts() {
  try {
    const data = await fetcher.get<{ hosts: Host[]; peers?: PeerName[] }>("/system/hosts", {
      quiet: true,
    });
    hosts.list = data.hosts ?? [];
    hosts.peers = data.peers ?? [];
  } catch (error) {
    console.error("Failed to fetch hosts:", error);
    hosts.list = [];
    hosts.peers = [];
  } finally {
    hosts.loaded = true;
  }
}
