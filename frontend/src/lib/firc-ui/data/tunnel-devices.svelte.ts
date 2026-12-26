import type { TunnelsRes } from "../types";
import { fetcher } from "../utils/fetcher";

export const tunnelDevices = $state({
  list: [] as { id: string; device: string; description?: string; desync: boolean }[],
  loaded: false,
});

let pending: Promise<void> | null = null;

export function loadTunnelDevices(): Promise<void> {
  pending ??= fetcher
    .get<TunnelsRes>("/tunnels", { quiet: true })
    .then((answer) => {
      tunnelDevices.list = (answer.tunnels ?? []).map((tn) => ({
        id: tn.id,
        device: tn.device,
        description: tn.description,
        desync: tn.desync === true,
      }));
      tunnelDevices.loaded = true;
    })
    .catch(() => {})
    .finally(() => {
      pending = null;
    });
  return pending;
}
