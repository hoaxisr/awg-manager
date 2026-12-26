import { strategies } from "./strategies.svelte";
import { hostOf } from "./strategy-check.svelte";
import { ask, StrategyRun } from "./strategy-run.svelte";

import type { StrategyCheckRes, StrategyFindsRes, StrategyFound, StrategySet } from "../../types";

const DIALOG_MS = 1000;
const BLOCK_MS = 3000;
const IDLE_MS = 10000;
const SITE_KEY = "strategy-find-site";
const SEEN_KEY = "strategy-find-seen";
const FIRST_SITE = "youtube.com";
const OWN_MAX = 32;
const TICKED = 3;
const NO_FINDS: StrategyFindsRes = { id: 0, site: "", set: "", found: [] };

export type Find = StrategyFound & { family: number; opened: number; tried: number; ms: number };
export type FindFamily = { family: number; rows: Find[]; hidden: number; open: boolean };
export type SearchWatch = "off" | "block" | "dialog";

function remembered(key: string): string {
  try {
    return localStorage.getItem(key) ?? "";
  } catch {
    return "";
  }
}

function remember(key: string, value: string) {
  try {
    localStorage.setItem(key, value);
  } catch {}
}

export class StrategySearch extends StrategyRun {
  site = $state.raw(remembered(SITE_KEY) || FIRST_SITE);
  set = $state.raw<StrategySet>("quick");
  finds = $state.raw<StrategyFindsRes>(NO_FINDS);
  readonly freeQuic = 0;
  #front = $state.raw<SearchWatch>("off");
  #open = $state.raw<number[]>([]);
  #added = $state.raw(false);
  #seen = $state.raw(Number(remembered(SEEN_KEY)));
  #read = "";
  #given = { site: this.site, set: this.set };
  #numbers = new Map<string, number>();

  get news(): boolean {
    return this.#front !== "dialog" && this.ended && this.check!.id !== this.#seen;
  }

  get idle(): boolean {
    return !(this.running || this.busy || this.adding);
  }

  get canStart(): boolean {
    return this.idle && !this.other && this.site.trim() !== "";
  }

  get free(): number {
    return OWN_MAX - strategies.rows.filter((row) => row.kind === "user" && !row.code).length;
  }

  get found(): Find[] {
    const saved = new Map(
      strategies.rows.filter((row) => row.kind === "user").map((row) => [row.text, row.id]),
    );
    return this.finds.found.map((find) => {
      const same = find.same || saved.get(find.text);
      return {
        ...find,
        proto: "tcp",
        n: this.#numbers.get(find.text)!,
        state: same ? "known" : "ok",
        same,
      };
    });
  }

  get #sorted(): { family: number; all: Find[] }[] {
    const families = new Map<number, Find[]>();
    const best = this.found.sort((a, b) => b.opened - a.opened || a.ms - b.ms || a.n - b.n);
    for (const find of best) {
      families.set(find.family, [...(families.get(find.family) ?? []), find]);
    }
    return [...families].map(([family, all]) => ({ family, all }));
  }

  get families(): FindFamily[] {
    return this.#sorted.map(({ family, all }) => {
      const open = this.#open.includes(family);
      const shown = all.filter(({ n }, i) => i === 0 || n in this.marks || n in this.names);
      return { family, rows: open ? all : shown, hidden: all.length - shown.length, open };
    });
  }

  get chosen(): Find[] {
    const sorted = this.#sorted;
    const auto = new Set(
      sorted
        .map(({ all }) => all[0])
        .filter((find) => find.state === "ok")
        .slice(0, TICKED)
        .map((find) => find.n),
    );
    return sorted
      .flatMap(({ all }) => all)
      .filter(({ n, state }) => state === "ok" && (this.marks[n] ?? (!this.#added && auto.has(n))));
  }

  toggle(n: number) {
    if (this.found.find((find) => find.n === n)?.state !== "ok") return;
    this.marks = { ...this.marks, [n]: !this.chosen.some((find) => find.n === n) };
    this.forgive(n);
  }

  unfold(family: number) {
    this.#open = this.#open.includes(family)
      ? this.#open.filter((x) => x !== family)
      : [...this.#open, family];
  }

  protected recount = async (): Promise<void> => {};

  async add(): Promise<string[] | null> {
    const names = await super.add();
    if (names) this.#added = true;
    return names;
  }

  watch(front: SearchWatch) {
    if (front === this.#front) return;
    this.#front = front;
    this.#see();
    this.#read = "";
    this.outdate();
    void this.look();
  }

  refresh(): Promise<void> {
    this.#read = "";
    return this.look();
  }

  protected get asleep(): boolean {
    const hidden = typeof document !== "undefined" && document.visibilityState === "hidden";
    return this.#front === "off" || hidden;
  }

  protected get wait(): number {
    if (this.#front === "off") return 0;
    if (this.#front === "dialog" && (this.running || this.other)) return DIALOG_MS;
    return this.running ? BLOCK_MS : IDLE_MS;
  }

  protected async read(now: StrategyCheckRes) {
    const key = [now.id, now.state, now.found].join();
    if (this.#front !== "dialog" || key === this.#read) return () => this.#take(now);
    const finds = await ask<StrategyFindsRes>("/strategy-finds");
    return () => {
      this.#read = key;
      this.#take(now, finds);
    };
  }

  #take(now: StrategyCheckRes, finds?: StrategyFindsRes) {
    const hunt = now.mode === "find" && now.state !== "idle";
    const id = hunt ? now.id : finds?.id;
    if (id && id !== this.finds.id) this.#begin(id);
    if (hunt) this.show(now);
    else if (this.running) this.#lose();
    this.other = !hunt && now.state === "running" ? now : null;
    if (finds?.id === this.finds.id) this.#adopt(finds);
    else if (finds && hunt) this.#read = "";
    this.#see();
  }

  #see() {
    if (this.#front !== "dialog" || !this.ended || this.check!.id === this.#seen) return;
    this.#seen = this.check!.id;
    remember(SEEN_KEY, String(this.#seen));
  }

  #lose() {
    this.show({ ...this.check!, state: "failed", found: this.finds.found.length });
  }

  #begin(id: number) {
    this.show(null);
    this.#numbers.clear();
    this.#open = [];
    this.#added = false;
    this.marks = {};
    this.names = {};
    this.failure = null;
    this.edits++;
    this.finds = { ...NO_FINDS, id };
  }

  #adopt(finds: StrategyFindsRes) {
    if (!this.finds.set && finds.set) {
      const { site, set } = this.#given;
      if (this.running || this.site === site) this.site = finds.site;
      if (this.running || this.set === set) this.set = finds.set;
      this.#given = { site: this.site, set: this.set };
    }
    for (const { text } of finds.found) {
      if (!this.#numbers.has(text)) this.#numbers.set(text, this.#numbers.size + 1);
    }
    this.finds = finds;
  }

  async start(): Promise<void> {
    const site = hostOf(this.site);
    if (!this.canStart || !site) return;
    const set = this.set;
    this.site = site;
    remember(SITE_KEY, site);
    this.failure = null;
    await this.act(async () => {
      const id = await this.request({ sites: [site], find: set });
      if (!id) return;
      const wait = { host: site, state: "wait" as const, opened: 0, tried: 0 };
      const none = { found: 0, done: 0, total: 0, leftS: 0, pick: [], rows: [] };
      this.#take(
        { id, mode: "find", state: "running", sites: [wait], ...none },
        { id, site, set, found: [] },
      );
      this.renew();
    });
  }
}

export const search = new StrategySearch();
