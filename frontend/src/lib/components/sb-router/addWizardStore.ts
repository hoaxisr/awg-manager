import { get, writable, type Readable, type Writable } from 'svelte/store';
import { goto } from '$app/navigation';
import { closeTrace } from './traceStore';
import { clearSelection } from './templatesStore';
import type { WizardEditMode } from './ruleWizardPrefill';
import type { SingboxRouterRule } from '$lib/types';

export type OutboundCategory = 'tunnel' | 'direct' | 'block';
export type WizardCompositeMode = 'urltest' | 'fallback' | 'selector';

export interface CustomMatcherFields {
  rulesList: string;
}

function emptyCustom(): CustomMatcherFields {
  return { rulesList: '' };
}

const openW: Writable<boolean> = writable(false);
const categoryW: Writable<OutboundCategory | null> = writable(null);
const tunnelW: Writable<string[]> = writable([]);
const compositeModeW: Writable<WizardCompositeMode> = writable('urltest');
const customW: Writable<CustomMatcherFields> = writable(emptyCustom());
const ruleLabelW: Writable<string> = writable('');
/** rule — правило, каким оно было при открытии визарда: сервер сверяет его с текущим. */
const editRuleW: Writable<{ index: number; rule: SingboxRouterRule } | null> = writable(null);
const editModeW: Writable<WizardEditMode | null> = writable(null);
const existingInlineRuleSetTagW: Writable<string | null> = writable(null);
const wasInlineTextW: Writable<boolean> = writable(false);

export const addWizardOpen: Readable<boolean> = { subscribe: openW.subscribe };
export const wizardOutboundCategory: Readable<OutboundCategory | null> = { subscribe: categoryW.subscribe };
export const wizardTunnelTags: Readable<string[]> = { subscribe: tunnelW.subscribe };
export const wizardCompositeMode: Readable<WizardCompositeMode> = { subscribe: compositeModeW.subscribe };
export const wizardCustom: Readable<CustomMatcherFields> = { subscribe: customW.subscribe };
export const wizardRuleLabel: Readable<string> = { subscribe: ruleLabelW.subscribe };
export const wizardEditRule: Readable<{ index: number; rule: SingboxRouterRule } | null> = { subscribe: editRuleW.subscribe };
export const wizardEditMode: Readable<WizardEditMode | null> = { subscribe: editModeW.subscribe };
export const wizardExistingInlineRuleSetTag: Readable<string | null> = {
  subscribe: existingInlineRuleSetTagW.subscribe,
};
export const wizardWasInlineText: Readable<boolean> = { subscribe: wasInlineTextW.subscribe };

function wizardUrl(open: boolean): string {
  const url = new URL(window.location.href);
  url.searchParams.set('tab', 'singbox');
  if (open) {
    url.searchParams.set('add', '1');
    url.searchParams.delete('trace');
    url.searchParams.delete('q');
  } else {
    url.searchParams.delete('add');
    url.searchParams.delete('edit');
  }
  return `${url.pathname}${url.search}${url.hash}`;
}

function pushWizardUrl(): void {
  if (typeof window === 'undefined') return;
  void goto(wizardUrl(true), { keepFocus: true, noScroll: true });
}

function replaceWizardUrlClosed(): void {
  if (typeof window === 'undefined') return;
  void goto(wizardUrl(false), { replaceState: true, keepFocus: true, noScroll: true });
}

function clearEditState(): void {
  editRuleW.set(null);
  editModeW.set(null);
  existingInlineRuleSetTagW.set(null);
  wasInlineTextW.set(false);
}

function resetWizardOnly(): void {
  openW.set(false);
  categoryW.set(null);
  tunnelW.set([]);
  compositeModeW.set('urltest');
  customW.set(emptyCustom());
  ruleLabelW.set('');
  clearEditState();
  clearSelection();
}

if (typeof window !== 'undefined') {
  window.addEventListener('popstate', () => {
    const sp = new URL(window.location.href).searchParams;
    if (sp.get('add') !== '1' && get(openW)) {
      resetWizardOnly();
    }
  });
}

export function openAddWizard(): void {
  closeTrace();
  clearEditState();
  compositeModeW.set('urltest');
  ruleLabelW.set('');
  openW.set(true);
  pushWizardUrl();
}

export function openEditWizard(
  ruleIndex: number,
  rule: SingboxRouterRule,
  prefill: {
    editMode: WizardEditMode;
    rulesList: string;
    label?: string;
    outboundCategory: OutboundCategory;
    tunnelTags: string[];
    compositeMode?: WizardCompositeMode;
    existingInlineRuleSetTag?: string;
    wasInlineText?: boolean;
  },
): void {
  closeTrace();
  editRuleW.set({ index: ruleIndex, rule });
  editModeW.set(prefill.editMode);
  existingInlineRuleSetTagW.set(prefill.existingInlineRuleSetTag ?? null);
  wasInlineTextW.set(prefill.wasInlineText ?? false);
  categoryW.set(prefill.outboundCategory);
  tunnelW.set([...prefill.tunnelTags]);
  compositeModeW.set(prefill.compositeMode ?? 'urltest');
  customW.set({ rulesList: prefill.rulesList });
  ruleLabelW.set(prefill.label ?? '');
  openW.set(true);
  pushWizardUrl();
}

/** Мастер записал правило, но правка ещё не закончена: повтор сверяется с записанным. */
export function setWizardEditRule(rule: SingboxRouterRule): void {
  editRuleW.update((edit) => edit && { ...edit, rule });
}

export function closeAddWizard(): void {
  const wasOpen = get(openW);
  resetWizardOnly();
  if (!wasOpen || typeof window === 'undefined') return;
  replaceWizardUrlClosed();
}

export function setOutboundCategory(c: OutboundCategory | null): void {
  categoryW.set(c);
}

export function setTunnelTags(tags: string[]): void {
  tunnelW.set([...tags]);
}

export function setWizardCompositeMode(mode: WizardCompositeMode): void {
  compositeModeW.set(mode);
}

export function toggleTunnelTag(tag: string): void {
  tunnelW.update((tags) => {
    const i = tags.indexOf(tag);
    if (i >= 0) return tags.filter((t) => t !== tag);
    return [...tags, tag];
  });
}

export function updateCustomField<K extends keyof CustomMatcherFields>(
  key: K,
  value: CustomMatcherFields[K],
): void {
  customW.update((c) => ({ ...c, [key]: value }));
}

export function setWizardRuleLabel(label: string): void {
  ruleLabelW.set(label);
}

export function resetWizardState(): void {
  categoryW.set(null);
  tunnelW.set([]);
  compositeModeW.set('urltest');
  customW.set(emptyCustom());
  ruleLabelW.set('');
}

