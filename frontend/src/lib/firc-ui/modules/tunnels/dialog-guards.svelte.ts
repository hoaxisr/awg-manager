import { tick } from "svelte";

import type { StrategyPicks } from "./strategy-picks.svelte";

const SETTLE_MS = 600;

const presses = (event: KeyboardEvent) => event.key === "Enter" || event.key === " ";

export function pressGuard(running: () => boolean) {
  let ran = false;
  let turnedAt = -SETTLE_MS;
  let pointerAt: number | null = null;
  let keyAt: number | null = null;

  $effect.pre(() => {
    if (running() === ran) return;
    ran = running();
    turnedAt = performance.now();
  });

  return {
    hold: {
      onpointerdown: () => (pointerAt = performance.now()),
      onkeydown: (event: KeyboardEvent) => {
        if (!presses(event)) return;
        if (!event.repeat) keyAt = performance.now();
        else if (event.key === "Enter") event.preventDefault();
      },
    },
    forgetKey(event: KeyboardEvent) {
      if (presses(event)) setTimeout(() => (keyAt = null));
    },
    meant(event: MouseEvent): boolean {
      const at = (event.detail > 0 ? pointerAt : keyAt) ?? performance.now();
      return at >= turnedAt + SETTLE_MS;
    },
  };
}

export function keepFocus(rows: () => unknown, list: () => HTMLElement | undefined) {
  let kept: HTMLElement | null = null;
  $effect.pre(() => {
    void rows();
    const held = document.activeElement;
    kept = list()?.contains(held) ? (held as HTMLElement) : null;
  });
  $effect(() => {
    void rows();
    if (kept?.isConnected && document.activeElement !== kept) kept.focus({ preventScroll: true });
  });
}

export async function addPicked(
  picks: StrategyPicks,
  dialog: {
    shown: () => boolean;
    list: () => HTMLElement | undefined;
    onadded?: (names: string[], open: boolean) => void;
    onrefused?: (error: unknown) => void;
  },
) {
  const names = await picks.add();
  if (names) return dialog.onadded?.(names, dialog.shown());
  if (!dialog.shown()) return picks.failure ? dialog.onrefused?.(picks.failure.error) : undefined;
  await tick();
  if (!picks.failure?.n) return;
  const row = dialog.list()?.querySelector(`[data-candidate="${picks.failure.n}"]`);
  row?.querySelector<HTMLElement>(".name, summary")?.focus();
}
