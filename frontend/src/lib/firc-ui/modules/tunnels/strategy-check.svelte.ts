import { uploadStrategyFile } from "./strategies.svelte";
import { haltCheck, StrategyRun } from "./strategy-run.svelte";

import type {
  StrategyCheckBase,
  StrategyCheckRes,
  StrategyFound,
  StrategyParseRes,
  StrategyProto,
  StrategyRow,
} from "../../types";
import { fetcher, HttpError } from "../../utils/fetcher";
import { fileToUpload } from "./strategies";
import { everySiteOpens } from "./strategy-check-text";

export const SITES_MAX = 5;

const PASTE_MAX = 65536;
const PARSE_MS = 400;
const POLL_MS = 1000;
const OPENS = 2;
const ATTEMPT_S = 5;
const SITES_KEY = "strategy-sites";
const SITES = ["youtube.com", "rutracker.org"];
const HOST =
  /^(?=.{1,253}$)([a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?\.)+(?!\d+$)[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$/;

type Score = { opens: number; opened: number; judged: boolean; tried: boolean };

export function hostOf(typed: string): string {
  const text = typed.trim();
  try {
    const url = new URL(/^[a-z][a-z0-9+.-]*:\/\//i.test(text) ? text : `https://${text}`);
    const host = url.hostname.replace(/\.$/, "");
    return HOST.test(host) ? host : "";
  } catch {
    return "";
  }
}

export function estimateS(tcp: number, quic: number, sites: number): number {
  const columns = sites * (Math.min(1, tcp) + Math.min(1, quic));
  const attempts = 3 * columns + sites * (tcp + quic);
  const longest = 3 + Math.max(tcp, quic);
  return Math.ceil(Math.max(attempts / 4, longest / 2)) * ATTEMPT_S;
}

function rememberedSites(): string[] {
  try {
    const list: unknown = JSON.parse(localStorage.getItem(SITES_KEY) ?? "");
    if (Array.isArray(list)) {
      const hosts = list.filter((host) => typeof host === "string" && hostOf(host) === host);
      if (hosts.length > 0) return [...new Set<string>(hosts)].slice(0, SITES_MAX);
    }
  } catch {}
  return SITES;
}

function scoresOf(check: StrategyCheckRes | null): Map<number, Score> {
  const scores = new Map<number, Score>();
  for (const { n, proto, cells } of check?.rows ?? []) {
    const closed = cells.filter((_, i) => check?.sites[i]?.[proto]?.state === "closed");
    const opens = closed.filter((cell) => cell.opened >= OPENS).length;
    scores.set(n, {
      opens,
      opened: closed.reduce((sum, cell) => sum + cell.opened, 0),
      judged: opens > 0 || closed.some((cell) => cell.state === "end"),
      tried: closed.some((cell) => cell.tried > 0),
    });
  }
  return scores;
}

export class StrategyImport extends StrategyRun {
  readonly saved: StrategyRow | null;
  text = $state.raw("");
  sites = $state.raw<string[]>(rememberedSites());
  found = $state.raw<StrategyFound[]>([]);
  free = $state.raw(0);
  freeQuic = $state.raw(0);
  parsing = $state.raw(false);
  parseError = $state.raw<unknown>(null);
  uploading = $state.raw(false);
  #scores = $state.raw(new Map<number, Score>());
  #listed: StrategyFound[] = [];
  #closed = false;
  #parseTimer: ReturnType<typeof setTimeout> | undefined;
  #parsed = 0;
  #line: Promise<unknown> = Promise.resolve();

  constructor(saved: StrategyRow | null = null) {
    super();
    this.saved = saved;
    if (!saved) return;
    const { name, text, notes, proto = "tcp", parts = [] } = saved;
    this.text = text;
    this.found = [{ n: 1, state: "known", proto, name, text, notes, parts }];
  }

  protected get asleep(): boolean {
    return this.#closed;
  }

  protected get wait(): number {
    return this.running || this.other ? POLL_MS : 0;
  }

  get everyOpen(): boolean {
    return this.ended && everySiteOpens(this.check!.sites);
  }

  get usable(): StrategyFound[] {
    return this.found.filter((c) => c.state === "ok");
  }

  get ordered(): StrategyFound[] {
    if (!this.ended) return this.found;
    const rank = (c: StrategyFound) => this.#scores.get(c.n) ?? { opens: 0, opened: 0 };
    return [...this.found].sort((a, b) => {
      const [x, y] = [rank(a), rank(b)];
      return (
        Number(b.state === "ok") - Number(a.state === "ok") ||
        y.opens - x.opens ||
        y.opened - x.opened ||
        a.n - b.n
      );
    });
  }

  get chosen(): StrategyFound[] {
    const proven = this.#proven;
    return this.ordered.filter(
      (c) => c.state === "ok" && (this.marks[c.n] ?? this.#auto(c, proven)),
    );
  }

  get #proven(): Set<StrategyProto> {
    const works = ({ n }: StrategyFound) => (this.#scores.get(n)?.opens ?? 0) > 0;
    return new Set(this.ended ? this.found.filter(works).map((c) => c.proto) : []);
  }

  get works(): number {
    return this.ended ? [...this.#scores.values()].filter((s) => s.opens > 0).length : 0;
  }

  get judged(): number {
    return [...this.#scores.values()].filter((s) => s.judged).length;
  }

  get tried(): number {
    return [...this.#scores.values()].filter((s) => s.tried).length;
  }

  get ready(): number {
    const { rows = [], sites = [] } = this.check ?? {};
    return rows.filter(({ proto, cells }) =>
      cells.every((cell, i) => {
        const state = sites[i]?.[proto]?.state;
        return state === "closed" ? !/^(wait|run)$/.test(cell.state) : state !== "wait";
      }),
    ).length;
  }

  get pick(): number[] {
    if (this.saved) return [1];
    const chosen = this.chosen.map((c) => c.n).sort((a, b) => a - b);
    return chosen.length > 0 ? chosen : (this.check?.pick ?? []);
  }

  get kinds(): { tcp: number; quic: number } {
    const pick = new Set(this.pick);
    const picked = this.found.filter((c) => pick.has(c.n));
    const quic = picked.filter((c) => c.proto === "quic").length;
    return { tcp: picked.length - quic, quic };
  }

  get idle(): boolean {
    return !(this.parsing || this.busy || this.running || this.adding || this.uploading);
  }

  get canCheck(): boolean {
    return this.idle && !this.other && this.sites.length > 0 && this.pick.length > 0;
  }

  #auto({ n, proto }: StrategyFound, proven: Set<StrategyProto>): boolean {
    if (this.check && !this.check.pick.includes(n)) return false;
    const score = this.ended ? this.#scores.get(n) : undefined;
    if (score?.judged) return score.opens > 0;
    return !proven.has(proto);
  }

  setText(text: string) {
    if (text === this.text) return;
    this.text = text;
    this.#drop();
    this.#parsed++;
    this.edits++;
    this.parseError = null;
    clearTimeout(this.#parseTimer);
    this.parsing = text.trim() !== "";
    if (this.parsing) this.#parseTimer = setTimeout(() => void this.parse(), PARSE_MS);
    else this.#adopt({ found: [], free: 0, freeQuic: 0 });
  }

  async parse(): Promise<void> {
    clearTimeout(this.#parseTimer);
    const asked = ++this.#parsed;
    this.parsing = true;
    this.parseError = null;
    try {
      if (new TextEncoder().encode(this.text).length > PASTE_MAX) {
        const body = { error: "too long", code: "text_long", arg: String(PASTE_MAX) };
        throw new HttpError(JSON.stringify(body), 400);
      }
      const read = await this.#read();
      if (asked === this.#parsed) this.#adopt(read);
    } catch (error) {
      if (asked !== this.#parsed) return;
      this.found = [];
      this.free = 0;
      this.freeQuic = 0;
      this.parseError = error;
    } finally {
      if (asked === this.#parsed) this.parsing = false;
    }
  }

  #read = () =>
    fetcher.post<StrategyParseRes>("/strategies/parse", { text: this.text }, { quiet: true });

  async refresh(): Promise<void> {
    if (!this.adding && !this.uploading) await this.recount();
  }

  protected async recount(): Promise<void> {
    if (this.saved || this.#closed || this.parsing || this.found.length === 0) return;
    const asked = ++this.#parsed;
    try {
      const read = await this.#read();
      if (asked !== this.#parsed) return;
      const shown = new Map(this.found.map((c) => [c.n, c.name]));
      const found = read.found.map((c) => ({ ...c, name: shown.get(c.n) ?? c.name }));
      this.#adopt({ ...read, found });
    } catch {}
  }

  #adopt({ found, free, freeQuic }: StrategyParseRes) {
    const old = new Map([...this.#listed].reverse().map((c) => [c.text, c.n]));
    const carried = <T>(from: Record<number, T>) => {
      const to: Record<number, T> = {};
      for (const c of found) {
        const was = old.get(c.text);
        if (was !== undefined && was in from) to[c.n] = from[was];
      }
      return to;
    };
    this.marks = carried(this.marks);
    this.names = carried(this.names);
    this.#listed = found;
    this.found = found;
    this.free = free;
    this.freeQuic = freeQuic;
  }

  addSite(typed: string): "" | "bad" | "many" {
    const host = hostOf(typed);
    if (!host) return "bad";
    if (this.sites.includes(host)) return "";
    if (this.sites.length >= SITES_MAX) return "many";
    this.#setSites([...this.sites, host]);
    return "";
  }

  removeSite(host: string) {
    this.#setSites(this.sites.filter((s) => s !== host));
  }

  #setSites(sites: string[]) {
    this.sites = sites;
    this.#drop();
    try {
      if (sites.length > 0) localStorage.setItem(SITES_KEY, JSON.stringify(sites));
    } catch {}
  }

  toggle(n: number) {
    if (!this.usable.some((c) => c.n === n)) return;
    this.marks = { ...this.marks, [n]: !this.chosen.some((c) => c.n === n) };
    this.forgive(n);
  }

  toggleAll() {
    const want = this.chosen.length === 0;
    const proven = this.#proven;
    const marks: Record<number, boolean> = {};
    for (const c of this.usable) if (this.#auto(c, proven) !== want) marks[c.n] = want;
    this.marks = marks;
    this.failure = null;
  }

  async upload(n: number, file: Blob): Promise<void> {
    const c = this.found.find((f) => f.n === n);
    const wanted = c && fileToUpload(c);
    if (!wanted || this.uploading) return;
    const edits = this.edits;
    this.uploading = true;
    this.failure = null;
    try {
      await uploadStrategyFile(wanted, file);
      this.#drop();
      await this.parse();
    } catch (error) {
      this.failure = { n: edits === this.edits ? n : 0, error, file: true };
    } finally {
      this.uploading = false;
    }
  }

  protected show(check: StrategyCheckRes | null) {
    super.show(check);
    this.#scores = scoresOf(check);
  }

  #inLine<T>(job: () => Promise<T>): Promise<T> {
    const run = this.#line.then(job);
    this.#line = run.catch(() => {});
    return run;
  }

  #drop() {
    this.turn++;
    const id = this.running ? this.check!.id : 0;
    this.busy = false;
    this.problem = null;
    this.failure = null;
    if (this.check) this.show(null);
    this.renew();
    if (id) void this.#inLine(() => haltCheck(id)).catch(() => {});
  }

  open = (): Promise<void> => this.look();

  close() {
    clearTimeout(this.#parseTimer);
    this.#parsed++;
    this.#closed = true;
    this.other = null;
    this.#drop();
  }

  poll(): Promise<void> {
    return this.running || this.other ? this.look() : Promise.resolve();
  }

  protected read = async (now: StrategyCheckRes) => () => this.#take(now);

  #take(now: StrategyCheckRes) {
    if (this.running && now.id === this.check!.id) return this.show(now);
    if (this.running) this.show({ ...this.check!, state: "failed" });
    this.other = now.state === "running" ? now : null;
  }

  start(): Promise<void> {
    if (!this.canCheck) return Promise.resolve();
    const turn = ++this.turn;
    const current = () => turn === this.turn;
    this.outdate();
    const { sites, text, pick, kinds } = this;
    const protoOf = new Map(this.found.map((c) => [c.n, c.proto]));
    this.failure = null;
    return this.act(() =>
      this.#inLine(async () => {
        if (!current()) return;
        const id = await this.request({ sites, text, pick }, current);
        if (!current()) return void (id && (await haltCheck(id).catch(() => {})));
        if (!id) return;
        const waiting = (): StrategyCheckBase => ({ state: "wait", opened: 0, tried: 0 });
        const tcp = kinds.tcp > 0 && { tcp: waiting() };
        const quic = kinds.quic > 0 && { quic: waiting() };
        this.show({
          id,
          state: "running",
          mode: "check",
          done: 0,
          total: sites.length * ((tcp ? 3 : 0) + (quic ? 3 : 0) + pick.length),
          leftS: 0,
          sites: sites.map((host) => ({ host, ...tcp, ...quic })),
          pick,
          rows: pick.map((n) => ({
            n,
            proto: protoOf.get(n) ?? "tcp",
            cells: sites.map(() => ({ state: "wait", opened: 0, tried: 0 })),
          })),
        });
        this.renew();
      }),
    );
  }
}
