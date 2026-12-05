import { t } from "../../data/locale.svelte";

import type { TunnelSpeedState } from "../../types";
import { toast } from "../../utils/events";
import { fetcher, HttpError } from "../../utils/fetcher";

const POLL_MS = 1000;
const FAILS_MAX = 4;
const RETRY_MS = 10_000;

function refusalOf(error: unknown): { status: number; text: string; noIperf3: boolean } {
  if (!(error instanceof HttpError)) return { status: 0, text: "", noIperf3: false };
  try {
    const body = JSON.parse(error.message) as { error?: string; iperf3?: boolean };
    return { status: error.status, text: body.error ?? "", noIperf3: body.iperf3 === false };
  } catch {
    return { status: error.status, text: error.message, noIperf3: false };
  }
}

export function mbpsText(v: number | null | undefined): string {
  if (v === null || v === undefined || !Number.isFinite(v)) return "—";
  return v < 10 ? v.toFixed(1) : String(Math.round(v));
}

export const noIperf3 = () =>
  t("iperf3 not found: install the iperf3 component or `opkg install iperf3`");

export const busyText = (ports: string) =>
  t(
    "The iperf3 server is busy: all ports {ports} are taken by other tests right now. Try later or pick another server in Settings.",
  ).replace("{ports}", () => ports);

class SpeedTest {
  state = $state<TunnelSpeedState | null>(null);
  finished = $state({ tunnel: "", key: "", mine: false, n: 0 });
  #mine = "";
  starting = $state(false);
  #lost: TunnelSpeedState["running"] = null;
  #timer: ReturnType<typeof setTimeout> | null = null;
  #inflight: AbortController | null = null;
  #fails = 0;
  #active = false;

  get busy(): boolean {
    return Boolean(this.state?.running);
  }

  runningOn(tunnel: string, key: string) {
    const r = this.state?.running;
    return r && r.tunnel === tunnel && r.key === key ? r : null;
  }

  setActive(active: boolean) {
    if (active === this.#active) return;
    this.#active = active;
    if (active) {
      document.addEventListener("visibilitychange", this.#onVisibility);
      void this.load();
    } else {
      document.removeEventListener("visibilitychange", this.#onVisibility);
      this.#stop();
    }
  }

  #onVisibility = () => {
    if (document.hidden) this.#stop();
    else void this.load();
  };

  #adopt(next: TunnelSpeedState) {
    const was = this.state?.running ?? this.#lost;
    this.#lost = null;
    this.state = next;
    this.#fails = 0;
    if (was && !next.running) {
      const mine = this.#mine === `${was.tunnel}|${was.key}`;
      this.#mine = "";
      this.finished = { tunnel: was.tunnel, key: was.key, mine, n: this.finished.n + 1 };
    }
    this.#schedule(POLL_MS);
  }

  #schedule(ms: number) {
    if (this.#timer !== null) clearTimeout(this.#timer);
    this.#timer = null;
    if (this.#active && (this.busy || this.#lost) && !document.hidden)
      this.#timer = setTimeout(() => void this.load(), ms);
  }

  async load(): Promise<void> {
    this.#inflight?.abort();
    const ctl = new AbortController();
    this.#inflight = ctl;
    try {
      const next = await fetcher.get<TunnelSpeedState>("/tunnels/speedtest", {
        quiet: true,
        signal: ctl.signal,
      });
      if (!ctl.signal.aborted) this.#adopt(next);
    } catch {
      if (ctl.signal.aborted) return;
      if (++this.#fails < FAILS_MAX) return void this.#schedule(POLL_MS * 2 ** this.#fails);
      if (this.state?.running) {
        this.#lost = this.state.running;
        this.state = { ...this.state, running: null };
      }
      this.#schedule(RETRY_MS);
    } finally {
      if (this.#inflight === ctl) this.#inflight = null;
    }
  }

  async start(tunnel: string, key: string): Promise<void> {
    this.#stop();
    this.starting = true;
    try {
      this.#adopt(
        await fetcher.post<TunnelSpeedState>(
          "/tunnels/speedtest",
          { id: tunnel, key },
          { quiet: true },
        ),
      );
      this.#mine = `${tunnel}|${key}`;
    } catch (error) {
      const r = refusalOf(error);
      toast.error(r.noIperf3 ? noIperf3() : r.text || t("Request failed"));
      void this.load();
    } finally {
      this.starting = false;
    }
  }

  async cancel(): Promise<void> {
    this.#stop();
    try {
      this.#adopt(await fetcher.delete<TunnelSpeedState>("/tunnels/speedtest", { quiet: true }));
      toast.info(t("Speed test cancelled"));
    } catch {
      toast.error(t("Request failed"));
    }
  }

  #stop() {
    if (this.#timer !== null) clearTimeout(this.#timer);
    this.#timer = null;
    this.#inflight?.abort();
    this.#inflight = null;
  }
}

export const speedtest = new SpeedTest();
