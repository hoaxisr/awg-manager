import { t } from "../../data/locale.svelte";
import { addStrategies, strategies, strategyFailure } from "./strategies.svelte";

import type { StrategyFound } from "../../types";
import { reasonText } from "./strategies";

const NAME = /^[a-z0-9][a-z0-9_-]{0,31}$/;

export type NameProblem = "name" | "taken";
export type Failure = { n: number; error: unknown; file: boolean };

function refusalOf(error: unknown): { name?: string; code?: string } {
  try {
    return JSON.parse((error as Error).message) ?? {};
  } catch {
    return {};
  }
}

export abstract class StrategyPicks {
  adding = $state.raw(false);
  failure = $state.raw<Failure | null>(null);
  protected marks = $state.raw<Record<number, boolean>>({});
  protected names = $state.raw<Record<number, string>>({});
  protected edits = 0;

  abstract get free(): number;
  abstract get freeQuic(): number;
  abstract get idle(): boolean;
  abstract get chosen(): StrategyFound[];
  protected abstract recount(): Promise<void>;

  get over(): number {
    return Math.max(0, this.chosen.length - this.free);
  }

  get overQuic(): number {
    const { length } = this.chosen.filter((c) => c.proto === "quic");
    return Math.max(0, length - this.freeQuic);
  }

  get fits(): boolean {
    return this.over === 0 && this.overQuic === 0;
  }

  get canAdd(): boolean {
    return this.idle && this.chosen.length > 0 && this.fits && this.nameProblems().size === 0;
  }

  nameOf(c: StrategyFound): string {
    return this.names[c.n] ?? c.name;
  }

  nameProblems(): Map<number, NameProblem> {
    const { chosen } = this;
    const taken = new Set(strategies.rows.filter((r) => r.kind === "user").map((r) => r.name));
    const uses = new Map<string, number>();
    for (const c of chosen) uses.set(this.nameOf(c), (uses.get(this.nameOf(c)) ?? 0) + 1);
    const problems = new Map<number, NameProblem>();
    for (const c of chosen) {
      const name = this.nameOf(c);
      if (!NAME.test(name)) problems.set(c.n, "name");
      else if (taken.has(name) || uses.get(name)! > 1) problems.set(c.n, "taken");
    }
    return problems;
  }

  markOf(c: StrategyFound, problems: Map<number, NameProblem>): string {
    if (this.failure?.n === c.n) return strategyFailure(this.failure.error);
    const problem = problems.get(c.n);
    return problem ? reasonText(problem, this.nameOf(c), "", t) : "";
  }

  rename(n: number, name: string) {
    this.names = { ...this.names, [n]: name };
    this.forgive(n);
  }

  protected forgive(n: number) {
    if (this.failure && (this.failure.n === n || this.failure.n === 0)) this.failure = null;
  }

  async add(): Promise<string[] | null> {
    if (!this.canAdd) return null;
    const list = this.chosen.map((c) => ({ n: c.n, name: this.nameOf(c), text: c.text }));
    const edits = this.edits;
    this.adding = true;
    this.failure = null;
    try {
      await addStrategies(list.map(({ name, text }) => ({ name, text })));
      return list.map(({ name }) => name);
    } catch (error) {
      const { name, code } = refusalOf(error);
      await this.recount();
      if (/^(quic_)?room$/.test(code ?? "") && !this.fits) return null;
      const n = edits === this.edits ? list.find((c) => c.name === name)?.n : 0;
      this.failure = { n: n ?? 0, error, file: false };
      return null;
    } finally {
      this.adding = false;
    }
  }
}
