import type { TunnelsRes } from "../types";
import { fetcher } from "../utils/fetcher";

export const tunnelDevices = $state({ list: [] as { device: string; desync: boolean }[] });

let pending: Promise<void> | null = null;

export function loadTunnelDevices(): Promise<void> {
  pending ??= fetcher
    .get<TunnelsRes>("/tunnels", { quiet: true })
    .then((answer) => {
      tunnelDevices.list = (answer.tunnels ?? []).map((tn) => ({
        device: tn.device,
        desync: tn.desync === true,
      }));
    })
    .catch(() => {})
    .finally(() => {
      pending = null;
    });
  return pending;
}
