import { StrategyPicks } from "./strategy-picks.svelte";

import type { StrategyCheckRes } from "../../types";
import { fetcher, HttpError } from "../../utils/fetcher";

const POLL_TIMEOUT_MS = 8000;
const SILENT_POLLS = 3;

type Progress = { id: number; part: number };

const always = () => true;

export const ask = <T>(path: string) =>
  fetcher.get<T>(path, { quiet: true, signal: AbortSignal.timeout(POLL_TIMEOUT_MS) });

export const haltCheck = (id: number) =>
  fetcher.delete<void>(`/strategy-check?id=${id}`, { quiet: true });

function furthest(was: Progress, now: StrategyCheckRes | null): Progress {
  const { id = 0, done = 0, total = 0 } = now ?? {};
  const part = total > 0 ? Math.min(1, done / total) : 0;
  return { id, part: id === was.id ? Math.max(was.part, part) : part };
}

export abstract class StrategyRun extends StrategyPicks {
  check = $state.raw<StrategyCheckRes | null>(null);
  other = $state.raw<StrategyCheckRes | null>(null);
  progress = $state.raw<Progress>({ id: 0, part: 0 });
  busy = $state.raw(false);
  problem = $state.raw<unknown>(null);
  protected turn = 0;
  #misses = $state.raw(0);
  #polled = 0;
  #heard = "";
  #timer: ReturnType<typeof setTimeout> | undefined;

  protected abstract get asleep(): boolean;
  protected abstract get wait(): number;
  protected abstract read(now: StrategyCheckRes): Promise<() => void>;

  get running(): boolean {
    return this.check?.state === "running";
  }

  get ended(): boolean {
    return this.check !== null && !this.running;
  }

  get silent(): boolean {
    return this.#misses >= SILENT_POLLS;
  }

  protected show(check: StrategyCheckRes | null) {
    this.check = check;
    this.progress = furthest(this.progress, check);
  }

  protected outdate() {
    this.#polled++;
    clearTimeout(this.#timer);
  }

  protected renew() {
    this.outdate();
    this.#misses = 0;
    this.#arm();
  }

  #arm() {
    clearTimeout(this.#timer);
    if (this.wait > 0) this.#timer = setTimeout(() => void this.look(), this.wait);
  }

  async look(): Promise<void> {
    if (this.asleep) return;
    this.outdate();
    const asked = this.#polled;
    try {
      const now = await ask<StrategyCheckRes>("/strategy-check");
      const take = await this.read(now);
      if (asked !== this.#polled) return;
      this.#misses = 0;
      const heard = `${now.id} ${now.state}`;
      if (heard !== this.#heard) this.problem = null;
      this.#heard = heard;
      take();
    } catch {
      if (asked === this.#polled) this.#misses++;
    } finally {
      if (asked === this.#polled) this.#arm();
    }
  }

  protected async act(job: () => Promise<void>): Promise<void> {
    const turn = this.turn;
    this.busy = true;
    this.problem = null;
    try {
      await job();
    } catch (error) {
      if (turn === this.turn) this.problem = error;
    } finally {
      if (turn === this.turn) this.busy = false;
    }
  }

  protected async request(body: object, wanted: () => boolean = always): Promise<number> {
    const send = async () => {
      const { id } = await fetcher.post<{ id: number }>("/strategy-check", body, { quiet: true });
      this.#heard = `${id} running`;
      return id;
    };
    try {
      return await send();
    } catch (error) {
      if (!(error instanceof HttpError && error.status === 409)) throw error;
      await this.look();
      return this.running || this.other || !wanted() ? 0 : send();
    }
  }

  async stop(): Promise<void> {
    const id = this.running ? this.check!.id : this.other?.id;
    if (!id || this.busy) return;
    const turn = this.turn;
    await this.act(async () => {
      await haltCheck(id);
      if (turn === this.turn) await this.look();
    });
  }
}
