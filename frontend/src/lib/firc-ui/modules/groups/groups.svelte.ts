import { tick } from "svelte";

import { groupPrefs } from "../../data/group-prefs.svelte";
import { followGroupsLoad, setKnownGroups } from "../../data/known-groups.svelte";
import { locale, t } from "../../data/locale.svelte";
import { ChangeTracker } from "../../utils/change-tracker.svelte";
import { ask } from "../../utils/confirm.svelte";
import { listKey, ListsController } from "./lists.svelte";

import { answerMode, answersItself, DNS, type AnswerMode } from "../../data/iface-choices";
import {
  DEFAULT_RESOLVE,
  ruleTakesPorts,
  syncIdle,
  type DeviceSelector,
  type Group,
  type GroupList,
  type GroupResolve,
  type Rule,
} from "../../types";
import { defaultGroup, defaultRule } from "../../utils/defaults";
import { overlay, toast } from "../../utils/events";
import { fetcher, HttpError, onWrite } from "../../utils/fetcher";
import { counted } from "../../utils/plural";
import { randomId } from "../../utils/random-id";
import { type SortDirection } from "../../utils/rule-sorter";
import {
  isSinkAnswer,
  isValidAnswer,
  isValidPorts,
  VALIDATOP_MAP,
} from "../../utils/rule-validators";
import {
  cloneGroupsWithNewIds as cloneGroupsWithNewIdsData,
  cloneGroupWithNewIds as cloneGroupWithNewIdsData,
  effectiveFetchVia,
  prependGroups as prependGroupsData,
  prependRules as prependRulesData,
  restoreGroupRulesOrder as restoreGroupRulesOrderData,
  sortGroupRules as sortGroupRulesData,
  toConfigPayload as toConfigPayloadData,
  withoutStale,
} from "./groups-data";
import { ifaceList, ifaceValue, sharedChain } from "./iface-list";
import { liveOfRecord, type GroupLive, type NetfilterState } from "./live-state";
import {
  computeOverlaps,
  ruleKey,
  type OverlapGroup,
  type OverlapKind,
  type RuleOverlap,
} from "./overlap";
import { saveBlocker, type SaveBlocker } from "./save-blocker";
import { moveBlock, rangeIds, selectableIds, selectedInOrder, toggleId } from "./selection";

export const GROUPS_STORE_CONTEXT = Symbol("groups-store");

const SEARCH_DEBOUNCE_MS = 150 as const;
const IMPORT_RULES_CHUNK_SIZE = 300 as const;
const IMPORT_GROUPS_CLONE_CHUNK_SIZE = 20 as const;
const IMPORT_GROUPS_INSERT_CHUNK_SIZE = 25 as const;
const LIVE_POLL_MS = 5000 as const;
/* One poll's longest wait for an answer, under LIVE_POLL_MS. */
const LIVE_TIMEOUT_MS = 4000 as const;
/* Three polls missed: the daemon's last word is no longer vouched for. */
const LIVE_STALE_MS = 15000 as const;
export const RULE_SEARCH_MATCH_PATTERN = 1 << 1;
export const RULE_SEARCH_MATCH_COMMENT = 1 << 2;

const clamp = (value: number, min: number, max: number) => Math.max(min, Math.min(max, value));

export function normalizeListUrl(value: string) {
  return (value ?? "").trim();
}

const NONE_ACCEPTED: ReadonlySet<string> = new Set();

export function acceptedRegexes(groups: Group[]): Set<string> {
  const accepted = new Set<string>();
  for (const group of groups) {
    for (const rule of group.rules ?? []) {
      if (rule.type === "regex" && rule.rule) accepted.add(rule.rule);
    }
  }
  return accepted;
}

export function patternIsInvalid(
  rule: Rule,
  accepted: ReadonlySet<string> = NONE_ACCEPTED,
): boolean {
  if (!rule.rule) return true;
  if (rule.type === "regex" && accepted.has(rule.rule)) return false;
  const validator = VALIDATOP_MAP[rule.type];
  return !validator || !validator(rule.rule);
}

export function ruleIsInvalid(
  rule: Rule,
  accepted: ReadonlySet<string> = NONE_ACCEPTED,
  mode: AnswerMode = "none",
): boolean {
  if (mode === "hosts" && (ruleTakesPorts(rule.type) || !isValidAnswer(rule.answer ?? "")))
    return true;
  if (mode === "routed" && rule.answer && !ruleTakesPorts(rule.type)) {
    if (!isValidAnswer(rule.answer) || isSinkAnswer(rule.answer)) return true;
  }
  if (rule.proto || rule.ports) {
    if (!ruleTakesPorts(rule.type) || !rule.proto) return true;
    if (rule.ports && !isValidPorts(rule.ports)) return true;
  }
  return patternIsInvalid(rule, accepted);
}

export function ruleIsBlank(rule: Rule): boolean {
  return (
    !rule.rule?.trim() &&
    !rule.comment?.trim() &&
    !rule.proto &&
    !rule.ports &&
    !rule.answer?.trim()
  );
}

export function invalidRulesByGroup(
  groups: Group[],
  accepted: ReadonlySet<string> = NONE_ACCEPTED,
): Map<string, string[]> {
  const byGroup = new Map<string, string[]>();
  for (const group of groups) {
    const mode = answerMode(group);
    const ids = (group.rules ?? [])
      .filter((rule) => !ruleIsBlank(rule) && ruleIsInvalid(rule, accepted, mode))
      .map((rule) => rule.id);
    if (ids.length > 0) byGroup.set(group.id, ids);
  }
  return byGroup;
}

export function groupTitle(group: Group) {
  return group.name.trim() || t("untitled");
}

export function isValidListUrl(value: string) {
  const normalized = normalizeListUrl(value);
  if (!normalized) return false;
  try {
    const parsed = new URL(normalized);
    return parsed.protocol === "http:" || parsed.protocol === "https:";
  } catch {
    return false;
  }
}

function deviceSelectorsEqual(a: DeviceSelector, b: DeviceSelector): boolean {
  return (
    a.allow.length === b.allow.length &&
    a.allow.every((value, i) => value === b.allow[i]) &&
    a.deny.length === b.deny.length &&
    a.deny.every((value, i) => value === b.deny[i])
  );
}

export function resolveEqual(a: GroupResolve | undefined, b: GroupResolve | undefined): boolean {
  const x = a ?? DEFAULT_RESOLVE();
  const y = b ?? DEFAULT_RESOLVE();
  return (
    x.tunnel === y.tunnel && x.server === y.server && (x.fallback ?? true) === (y.fallback ?? true)
  );
}

export type GroupFieldError = { group: string; field: string; error: string };

export function groupRefusal(error: unknown): GroupFieldError | null {
  if (!(error instanceof HttpError) || error.status !== 400) return null;
  try {
    const body = JSON.parse(error.message) as { error?: string; field?: string; group?: string };
    if (!body.field || !body.group) return null;
    return { group: body.group, field: body.field, error: body.error ?? error.message };
  } catch {
    return null;
  }
}

export type GroupDialogPayload = {
  name: string;
  icon?: string;
  interface: string | string[];
  devices: DeviceSelector;
  lists?: { id?: string; url: string; interval: number; fetchVia: string }[];
  resolve: GroupResolve;
  cloudflare: boolean;
  check?: string;
  position?: "start" | "end";
};

export const LISTS_MAX = 16;

function newList(
  taken: GroupList[],
  item: { url: string; interval: number; fetchVia?: string },
): GroupList {
  let id = randomId();
  while (taken.some((list) => list.id === id)) id = randomId();
  return {
    id,
    url: item.url,
    interval: item.interval,
    fetchVia: item.fetchVia ?? "wan",
    lastUpdate: 0,
    rulesTotal: 0,
    sync: syncIdle(),
  };
}

export type VisibleGroup = {
  group_index: number;
  ruleIndices: number[] | null;
};

export type GroupDragData = {
  group_id: string;
  group_index: number;
  name: string;
  count: number;
};

export type GroupDropSlotData = {
  group_index: number;
  insert: "before" | "after";
};

export type GroupDuplicateConflict = {
  ruleId: string;
  rulePattern: string;
  ruleType: string;
  groupId: string;
  groupName: string;
  inCurrentGroup: boolean;
  duplicateKey: string;
  totalRulesWithSameKey: number;
  kind: OverlapKind;
};

export type DuplicateRuleFocusRequest = {
  groupId: string;
  ruleId: string;
  nonce: number;
};

type DuplicateComputationResult = {
  duplicateRules: Set<string>;
  duplicateGroups: Set<string>;
  duplicateRuleKeys: Map<string, string>;
  duplicateConflictsByGroup: Map<string, GroupDuplicateConflict[]>;
  ruleOverlaps: Map<string, RuleOverlap>;
};

type SearchIndexRule = {
  id: string;
  patternLower: string;
  commentLower: string;
};

type SearchIndexGroup = {
  id: string;
  nameLower: string;
  rules: SearchIndexRule[];
};

type SearchHighlightSegment = {
  text: string;
  matched: boolean;
};

type GroupsStoreOptions = {
  onRenderComplete?: () => void;
};

const OUTSIDE_WRITE =
  /^\/groups(\?|$|\/[0-9a-f]{8}(\?|$|\/rules))|^\/system\/autolist\/candidates\/[^/]+\/add/;

const LIST_UNTRACKED = [
  "rulesTotal",
  "lastUpdate",
  "sync",
  "url",
  "savedUrl",
  "interval",
  "fetchVia",
];

const DAEMON_ONLY = ["live", "liveReason", "active", "interfaces"];

function stripLive(group: any): Group {
  const out = { ...group };
  for (const key of DAEMON_ONLY) delete out[key];
  return out;
}

function same(a: unknown, b: unknown): boolean {
  if (a === b) return true;
  if (typeof a !== "object" || typeof b !== "object" || a === null || b === null) return false;
  if (Array.isArray(a) !== Array.isArray(b)) return false;
  const ka = Object.keys(a).filter((k) => (a as any)[k] !== undefined);
  const kb = Object.keys(b).filter((k) => (b as any)[k] !== undefined);
  return ka.length === kb.length && ka.every((k) => same((a as any)[k], (b as any)[k]));
}

function mergeFields<T extends object>(mine: T, base: T, theirs: T, skip: string[] = []): T {
  const out: any = { ...mine };
  const keys = new Set([...Object.keys(mine), ...Object.keys(base), ...Object.keys(theirs)]);
  for (const key of keys) {
    if (skip.includes(key)) continue;
    if (same((mine as any)[key], (base as any)[key])) {
      if ((theirs as any)[key] === undefined) delete out[key];
      else out[key] = (theirs as any)[key];
    }
  }
  return out;
}

function mergeById<T extends { id: string }>(
  mine: T[],
  base: T[],
  theirs: T[],
  both: (mine: T, base: T, theirs: T) => T,
): T[] {
  const was = new Map(base.map((x) => [x.id, x]));
  const now = new Map(theirs.map((x) => [x.id, x]));
  const kept = new Set(mine.map((x) => x.id));
  const out: T[] = [];
  for (const item of mine) {
    const before = was.get(item.id);
    const after = now.get(item.id);
    if (!before) out.push(item);
    else if (!after) {
      if (!same(item, before)) out.push(item);
    } else out.push(both(item, before, after));
  }
  for (const item of theirs) if (!was.has(item.id) && !kept.has(item.id)) out.push(item);
  return out;
}

function bodyShape(group: any): Group {
  const { lists, resolver: _resolver, ...rest } = stripLive(group) as any;
  return withoutStale({
    ...rest,
    lists: (lists ?? []).map((list: any) => ({
      id: list.id,
      url: list.url,
      interval: list.interval,
      fetchVia: effectiveFetchVia(rest.interface, list),
    })),
  }) as Group;
}

export function mergeOutside(current: Group[], base: Group[], daemon: Group[]): Group[] {
  const [mine, was, now] = [current, base, daemon].map((side) => side.map(bodyShape));
  return mergeById(mine, was, now, (mine, was, now) => ({
    ...mergeFields(mine, was, now, ["rules"]),
    rules: mergeById(mine.rules ?? [], was.rules ?? [], now.rules ?? [], (m, w, n) =>
      mergeFields(m, w, n),
    ),
  }));
}

export function iconOnlyChanges(
  body: Group[],
  daemon: Group[],
): Map<string, string | undefined> | null {
  if (body.length !== daemon.length) return null;
  const out = new Map<string, string | undefined>();
  for (let i = 0; i < body.length; i++) {
    const { icon: mine, ...a } = bodyShape(body[i]);
    const { icon: theirs, ...b } = bodyShape(daemon[i]);
    if (a.id !== b.id || !same(a, b)) return null;
    if (mine !== theirs) out.set(a.id, mine);
  }
  return out.size > 0 ? out : null;
}

export class GroupsStore {
  onRenderComplete?: () => void;

  tracker = $state(new ChangeTracker<Group[]>([], LIST_UNTRACKED));
  data = $derived.by(() => this.tracker.data);
  dataRevision = $state(0);

  lists = new ListsController((id) => this.data.find((group) => group.id === id), {
    listGroups: () => this.data.filter((group) => group.lists?.length),
    isOpen: (id) => Boolean(this.open_state[id]),
    query: () => this.searchValue.trim().toLowerCase(),
    isSaved: (groupId, listId) => this.listSaved(groupId, listId),
    pageLoaded: () => this.refreshDuplicateRuleIds(),
    daemonHolds: (groupId, listId, url) => {
      const baseline = this.#listMetaBaseline.get(listKey(groupId, listId));
      if (baseline) baseline.daemonUrl = url;
    },
  });

  #listMetaBaseline = new Map<
    string,
    { url: string; daemonUrl: string; interval: number; fetchVia: string }
  >();

  resetListMetaBaseline(groups: Group[], { saved = false } = {}) {
    this.#listMetaBaseline.clear();
    for (const group of groups) {
      for (const list of group.lists ?? []) {
        this.#listMetaBaseline.set(listKey(group.id, list.id), {
          url: saved ? list.url : (list.savedUrl ?? list.url),
          daemonUrl: list.url,
          interval: list.interval ?? 86400,
          fetchVia: effectiveFetchVia(group.interface, list),
        });
      }
    }
  }

  #forgetListMeta(groupId: string, listId?: string) {
    for (const key of [...this.#listMetaBaseline.keys()]) {
      if (listId === undefined ? key.startsWith(`${groupId}/`) : key === listKey(groupId, listId)) {
        this.#listMetaBaseline.delete(key);
      }
    }
  }

  listMetaDirty(groupId: string, listId?: string): boolean {
    const group = this.data.find((g) => g.id === groupId);
    if (!group) return false;
    for (const list of group.lists ?? []) {
      if (listId !== undefined && list.id !== listId) continue;
      const baseline = this.#listMetaBaseline.get(listKey(groupId, list.id));
      if (!baseline) return true;
      if (
        list.url !== baseline.url ||
        list.url !== baseline.daemonUrl ||
        (list.interval ?? 86400) !== baseline.interval ||
        effectiveFetchVia(group.interface, list) !== baseline.fetchVia
      ) {
        return true;
      }
    }
    return false;
  }

  listSaved(groupId: string, listId: string): boolean {
    return this.#listMetaBaseline.has(listKey(groupId, listId));
  }

  get hasListMetaEdits(): boolean {
    for (const group of this.data) {
      if (this.listMetaDirty(group.id)) return true;
    }
    return false;
  }

  acceptedRegex = $state<ReadonlySet<string>>(NONE_ACCEPTED);
  invalidRules = $derived(invalidRulesByGroup(this.tracker.data, this.acceptedRegex));
  /* A getter, not $derived: lists state changes behind it between reads. */
  get canSave() {
    return (
      (this.tracker.isDirty || this.lists.hasPendingEdits || this.hasListMetaEdits) &&
      this.invalidRules.size === 0 &&
      this.validListUrls &&
      !this.lists.syncBlockingSave
    );
  }

  get saveBlocker(): SaveBlocker | null {
    return saveBlocker({
      invalidRules: this.invalidRules.size,
      validListUrls: this.validListUrls,
      listSyncing: this.lists.syncBlockingSave !== undefined,
    });
  }

  listUrlErrors = $derived.by(() => {
    const errors = new Map<string, string>();
    const keysByUrl = new Map<string, string[]>();

    for (const group of this.data) {
      for (const list of group.lists ?? []) {
        const key = listKey(group.id, list.id);
        const normalized = normalizeListUrl(list.url ?? "");

        if (!isValidListUrl(normalized)) {
          errors.set(key, "Invalid URL");
          continue;
        }

        const keys = keysByUrl.get(normalized) ?? [];
        keys.push(key);
        keysByUrl.set(normalized, keys);
      }
    }

    for (const keys of keysByUrl.values()) {
      if (keys.length <= 1) continue;
      for (const key of keys) errors.set(key, "List already exists");
    }

    return errors;
  });
  validListUrls = $derived(this.listUrlErrors.size === 0);

  hasListUrlError(groupId: string, listId: string): boolean {
    return this.listUrlErrors.has(listKey(groupId, listId));
  }

  listUrlErrorMessage(groupId: string, listId: string): string {
    const reason = this.listUrlErrors.get(listKey(groupId, listId));
    if (reason === "List already exists") return t("List already exists");
    if (reason === "Invalid URL") return t("Invalid URL");
    return "";
  }

  open_state = $state<Record<string, boolean>>({});

  get #shownIds(): string[] {
    return selectableIds(this.data, this.searchActive, this.visibilityMap);
  }

  get anyShownOpen(): boolean {
    return this.#shownIds.some((id) => this.open_state[id]);
  }

  setOpen = (groupId: string, open: boolean) => {
    if (open) {
      for (const list of this.data.find((g) => g.id === groupId)?.lists ?? []) {
        const key = listKey(groupId, list.id);
        const state = this.lists.pageState[key];
        if (state?.failed) this.lists.pageState[key] = { ...state, failed: false };
      }
    }
    this.open_state[groupId] = open;
  };

  setShownOpen = async (open: boolean) => {
    if (this.searchActive) await this.#searchSettled();
    for (const id of this.#shownIds) this.setOpen(id, open);
  };

  selectedIds = $state<string[]>([]);

  get selection(): string[] {
    return selectedInOrder(this.selectedIds, this.data);
  }

  isSelected(id: string): boolean {
    return this.selectedIds.includes(id);
  }

  anchorId = $state<string | null>(null);

  toggleSelected(id: string) {
    this.selectedIds = toggleId(this.selection, id);
    this.anchorId = id;
  }

  selectRange(id: string, add: boolean) {
    const range = rangeIds(this.#shownIds, this.anchorId, id);
    if (!range) {
      this.toggleSelected(id);
      return;
    }
    this.selectedIds = add ? [...new Set([...this.selection, ...range])] : range;
  }

  clearSelection() {
    if (this.selectedIds.length) this.selectedIds = [];
    this.anchorId = null;
  }

  setSelection(ids: readonly string[], anchor?: string | null) {
    this.selectedIds = selectedInOrder(ids, this.data);
    if (anchor !== undefined) this.anchorId = anchor;
  }

  setRulesEnabled(group_index: number, indices: readonly number[] | null, enable: boolean) {
    const group = this.data[group_index];
    if (!group) return;
    let changed = false;
    const each = indices ?? group.rules.map((_, i) => i);
    for (const i of each) {
      const rule = group.rules[i];
      if (rule && rule.enable !== enable) {
        rule.enable = enable;
        changed = true;
      }
    }
    if (changed) this.markDataRevision();
  }

  async selectAll() {
    if (this.searchActive) await this.#searchSettled();
    this.selectedIds = selectableIds(this.data, this.searchActive, this.visibilityMap);
  }

  async #searchSettled(maxMs = 5000) {
    const until = Date.now() + maxMs;
    while (
      (this.#debounceTimer !== null || this.searchPending || this.#searchRuns > 0) &&
      Date.now() < until
    ) {
      await new Promise((resolve) => setTimeout(resolve, 16));
    }
  }

  #editSelected(edit: (group: Group) => void) {
    const wanted = new Set(this.selection);
    if (!wanted.size) return;
    for (const group of this.data) {
      if (wanted.has(group.id)) edit(group);
    }
    this.markDataRevision();
  }

  setSelectedChain(list: string[]) {
    this.#editSelected((group) => {
      if (sharedChain([group, { interface: list }]) !== null) return;
      this.setInterface(group, ifaceValue(list));
    });
  }

  setInterface(group: Group, value: string | string[]) {
    group.interface = value;
  }

  setSelectedResolve(r: GroupResolve) {
    this.#editSelected((group) => {
      if (ifaceList(group).some(answersItself)) return;
      if (group.interface === DNS) {
        if (r.server !== "") group.resolve = { ...group.resolve, server: r.server };
        return;
      }
      const keepOff = r.tunnel && group.resolve?.fallback === false;
      const next: GroupResolve = { tunnel: r.tunnel, server: r.server };
      if (keepOff) next.fallback = false;
      if (!resolveEqual(group.resolve, next)) group.resolve = next;
    });
  }

  setSelectedDevices(edit: (group: Group) => DeviceSelector | null) {
    this.#editSelected((group) => {
      const next = edit(group);
      if (next !== null) group.devices = next;
    });
  }

  setSelectedEnable(enable: boolean) {
    this.#editSelected((group) => {
      if (group.enable !== enable) group.enable = enable;
    });
  }

  /* One confirm naming the count, then no per-group one. */
  deleteSelected = async () => {
    const doomed = new Set(this.selection);
    if (!doomed.size) return;
    const names = this.data.filter((g) => doomed.has(g.id)).map((g) => groupTitle(g));
    const ok = await ask({
      tone: "danger",
      title: t("Delete the selected groups ({n})?").replace("{n}", String(doomed.size)),
      message: t("They go away once you save:"),
      items: names,
      confirm: t("Delete {n}").replace("{n}", String(doomed.size)),
    });
    if (!ok) return;
    for (let i = this.data.length - 1; i >= 0; i--) {
      if (doomed.has(this.data[i].id)) this.#removeGroupAt(i);
    }
    this.markDataRevision();
  };

  searchValue = $state("");
  visibleGroups = $state<VisibleGroup[]>([]);
  searchPending = $state(false);
  searchMatchedGroupIds = $state<Set<string>>(new Set());
  searchRuleMatchMaskById = $state<Map<string, number>>(new Map());

  normalizedSearch = $derived(this.searchValue.trim().toLowerCase());
  searchActive = $derived(Boolean(this.normalizedSearch));

  searchIndex = $state<SearchIndexGroup[]>([]);
  searchIndexRevision = $state(-1);

  visibilityMap = $derived(new Map(this.visibleGroups.map((v) => [v.group_index, v.ruleIndices])));

  noVisibleGroups = $derived(
    this.searchActive && !this.searchPending && this.visibleGroups.length === 0,
  );

  finishedGroupsCount = $state(0);
  fetchError = $state(false);
  dataLoaded = $state(false);
  groupFieldError = $state<GroupFieldError | null>(null);

  clearGroupFieldError() {
    this.groupFieldError = null;
  }

  #live = $state<Record<string, GroupLive>>({});
  netfilter = $state<NetfilterState | null>(null);
  checkedAt = $state(0);
  noAnswer = $state(false);
  #liveTimer: ReturnType<typeof setInterval> | null = null;
  #livePolling = false;
  #pollFailing = false;
  /* An answer is taken only if its ticket beats the last taken: a PUT's can land after a later poll's. */
  #liveSeq = 0;
  #liveTaken = 0;
  #netfilterTaken = 0;

  liveOf(groupId: string): GroupLive | undefined {
    return this.#live[groupId];
  }

  #liveTicket() {
    return { seq: ++this.#liveSeq, sentAt: Date.now() };
  }

  #takeNetfilter(netfilter: NetfilterState, ticket: { seq: number }) {
    if (ticket.seq <= this.#netfilterTaken) return;
    this.#netfilterTaken = ticket.seq;
    this.netfilter = netfilter;
  }

  #takeLive(records: any[], ticket: { seq: number; sentAt: number }) {
    if (ticket.seq <= this.#liveTaken) return;
    this.#liveTaken = ticket.seq;
    const next: Record<string, GroupLive> = {};
    for (const record of records) {
      const live = liveOfRecord(record);
      if (live) next[record.id] = live;
    }
    this.#live = next;
    this.checkedAt = ticket.sentAt;
    this.noAnswer = false;
  }

  groupDirty(group: Group): boolean {
    return (
      this.tracker.isDirtyWithin(group) ||
      this.listMetaDirty(group.id) ||
      this.lists.groupRuleEdits(group.id).length > 0
    );
  }

  pollLive = async () => {
    if (this.#livePolling) return;
    this.#livePolling = true;
    const ticket = this.#liveTicket();
    const opts = { quiet: true, signal: AbortSignal.timeout(LIVE_TIMEOUT_MS) };
    try {
      const [netfilter, answer] = await Promise.all([
        fetcher.get<NetfilterState>("/system/netfilter", opts),
        fetcher.get<{ groups?: any[] }>("/groups", opts),
      ]);
      this.#takeNetfilter(netfilter, ticket);
      this.#takeLive(answer?.groups ?? [], ticket);
      if (this.#pollFailing) console.info("Live state polls answer again");
      this.#pollFailing = false;
    } catch (error) {
      /* Once per run of failures, not twice every five seconds. */
      if (!this.#pollFailing) console.error("Failed to poll live state:", error);
      this.#pollFailing = true;
      if (this.checkedAt > 0 && Date.now() - this.checkedAt > LIVE_STALE_MS) {
        this.noAnswer = true;
      }
    } finally {
      this.#livePolling = false;
    }
  };

  #onVisibility = () => {
    if (document.visibilityState === "visible") {
      void this.pollLive();
      this.#armLiveTimer();
    } else {
      this.#disarmLiveTimer();
    }
  };

  #armLiveTimer() {
    this.#disarmLiveTimer();
    this.#liveTimer = setInterval(() => void this.pollLive(), LIVE_POLL_MS);
  }

  #disarmLiveTimer() {
    if (this.#liveTimer !== null) clearInterval(this.#liveTimer);
    this.#liveTimer = null;
  }

  startLivePolling() {
    if (typeof document === "undefined") return;
    document.addEventListener("visibilitychange", this.#onVisibility);
    if (document.visibilityState === "visible") this.#armLiveTimer();
  }

  #stopLivePolling() {
    this.#disarmLiveTimer();
    if (typeof document !== "undefined") {
      document.removeEventListener("visibilitychange", this.#onVisibility);
    }
  }

  isAllRendered = $derived(
    this.dataLoaded &&
      (this.data.length === 0 || this.finishedGroupsCount >= this.data.length || this.searchActive),
  );

  isEmptyData = $derived(
    this.dataLoaded &&
      !this.fetchError &&
      !this.searchActive &&
      !this.searchPending &&
      this.data.length === 0,
  );
  duplicateRuleIds = $state<Set<string>>(new Set());
  duplicateGroupIds = $state<Set<string>>(new Set());
  duplicateRuleKeys = $state<Map<string, string>>(new Map());
  duplicateConflictsByGroup = $state<Map<string, GroupDuplicateConflict[]>>(new Map());
  ruleOverlaps = $state<Map<string, RuleOverlap>>(new Map());
  activeDuplicateKey = $state<string | null>(null);
  duplicateHighlightPinned = $state(false);
  highlightedRuleId = $state<string | null>(null);
  duplicateFocusRequest = $state<DuplicateRuleFocusRequest | null>(null);

  renderGroupsLimit = $state(1);
  renderGroupsTimeout: number | null = null;

  #forcedGroupIds = new Set<string>();
  #forcedRuleIdsByGroup = new Map<string, Set<string>>();
  #forcedSearchKey = "";
  #debounceTimer: number | null = null;
  #duplicateRuleIdsTimer: number | null = null;
  #highlightedRuleTimer: number | null = null;
  #searchIndexBuildToken = 0;
  #searchIndexBuilding = false;
  #dispose: (() => void) | null = null;
  #offWrite: () => void;

  constructor(options: GroupsStoreOptions = {}) {
    this.onRenderComplete = options.onRenderComplete;
    this.#offWrite = onWrite(this.#outsideWrite);
    this.#setupEffects();
  }

  #setupEffects() {
    this.#dispose = $effect.root(() => {
      $effect(() => {
        if (typeof window === "undefined" || !this.canSave) return;

        const handleBeforeUnload = (event: BeforeUnloadEvent) => {
          event.preventDefault();
        };

        window.addEventListener("beforeunload", handleBeforeUnload);
        return () => window.removeEventListener("beforeunload", handleBeforeUnload);
      });

      $effect(() => {
        const query = this.normalizedSearch;
        this.dataRevision;
        this.data.length;

        if (this.#debounceTimer) {
          clearTimeout(this.#debounceTimer);
          this.#debounceTimer = null;
        }

        if (!query) {
          this.#cancelSearchIndexBuild();
          this.visibleGroups = this.data.map((_, index) => ({
            group_index: index,
            ruleIndices: null,
          }));
          this.#clearSearchMatches();
          this.searchPending = false;
          void this.lists.searchLists();
          return;
        }

        this.searchPending = true;

        if (this.searchIndexRevision !== this.dataRevision) {
          this.#startSearchIndexBuild();
        }

        if (typeof window === "undefined") {
          void this.#runSearch();
          return;
        }

        this.#debounceTimer = window.setTimeout(() => {
          this.#debounceTimer = null;
          void this.#runSearch();
        }, SEARCH_DEBOUNCE_MS);
      });

      $effect(() => {
        if (this.searchActive) {
          this.renderGroupsLimit = this.data.length;
          if (this.renderGroupsTimeout) {
            clearTimeout(this.renderGroupsTimeout);
            this.renderGroupsTimeout = null;
          }
        } else {
          this.scheduleGroupsNext();
        }
      });

      $effect(() => {
        this.data.length;
        this.scheduleGroupsNext();
      });

      $effect(() => {
        if (this.isAllRendered) {
          this.onRenderComplete?.();
        }
      });

      return () => {
        if (this.#debounceTimer) {
          clearTimeout(this.#debounceTimer);
          this.#debounceTimer = null;
        }

        if (this.#duplicateRuleIdsTimer) {
          clearTimeout(this.#duplicateRuleIdsTimer);
          this.#duplicateRuleIdsTimer = null;
        }

        if (this.#highlightedRuleTimer) {
          clearTimeout(this.#highlightedRuleTimer);
          this.#highlightedRuleTimer = null;
        }

        if (this.renderGroupsTimeout) {
          clearTimeout(this.renderGroupsTimeout);
          this.renderGroupsTimeout = null;
        }
      };
    });
  }

  destroy() {
    if (typeof window !== "undefined") {
      window.removeEventListener("keydown", this.handleSaveShortcut);
    }

    this.lists.destroy();
    this.#stopLivePolling();
    this.#offWrite();

    if (this.#dispose) {
      this.#dispose();
      this.#dispose = null;
    }
  }

  mount = async ({ ifClean = false } = {}) => {
    const saves = this.#saves;
    if (!this.dataLoaded) this.finishedGroupsCount = 0;
    this.fetchError = false;
    try {
      const ticket = this.#liveTicket();
      const request = fetcher
        .get<{ groups: Group[] }>("/groups?with_rules=true")
        .then((answer) => answer?.groups ?? []);
      followGroupsLoad(request);
      const records = await request;
      this.#takeLive(records, ticket);
      void fetcher
        .get<NetfilterState>("/system/netfilter", { quiet: true })
        .then((netfilter) => this.#takeNetfilter(netfilter, ticket))
        .catch((error) => console.error("Failed to read netfilter state:", error));
      const fetched = records.map(stripLive);
      if (ifClean && (this.#hasEdits() || saves !== this.#saves)) return;
      this.tracker = new ChangeTracker(fetched, LIST_UNTRACKED);
      this.acceptedRegex = acceptedRegexes(fetched);
      this.dataRevision = 0;
      this.resetListMetaBaseline(fetched);

      for (const group of fetched) {
        const running = group.lists?.some(
          (list) => list.sync?.state === "queued" || list.sync?.state === "fetching",
        );
        if (running) void this.lists.followSync(group.id);
      }
    } catch (error) {
      this.fetchError = true;
      console.error("Failed to load groups:", error);
    } finally {
      this.refreshDuplicateRuleIds();
      this.dataLoaded = true;
    }

    if (typeof window !== "undefined") {
      window.addEventListener("keydown", this.handleSaveShortcut);
    }
  };

  handleSaveShortcut = (event: KeyboardEvent) => {
    if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "s") {
      if (this.canSave || this.saveBlocker !== null) {
        event.preventDefault();
        this.saveChanges();
      }
    }
  };

  forceVisibleGroup(groupId: string) {
    if (!this.normalizedSearch) return;
    this.#forcedGroupIds.add(groupId);
    this.#forcedSearchKey = this.normalizedSearch;
  }

  forceVisibleRule(groupId: string, ruleId: string) {
    if (!this.normalizedSearch) return;
    let forced = this.#forcedRuleIdsByGroup.get(groupId);
    if (!forced) {
      forced = new Set<string>();
      this.#forcedRuleIdsByGroup.set(groupId, forced);
    }
    forced.add(ruleId);
    this.#forcedSearchKey = this.normalizedSearch;
  }

  removeForcedGroup(groupId: string) {
    this.#forcedGroupIds.delete(groupId);
    this.#forcedRuleIdsByGroup.delete(groupId);
  }

  removeForcedRule(groupId: string, ruleId: string) {
    const forced = this.#forcedRuleIdsByGroup.get(groupId);
    if (!forced) return;
    forced.delete(ruleId);
    if (!forced.size) this.#forcedRuleIdsByGroup.delete(groupId);
  }

  moveForcedRule(sourceGroupId: string, targetGroupId: string, ruleId: string) {
    if (sourceGroupId === targetGroupId) return;
    const forced = this.#forcedRuleIdsByGroup.get(sourceGroupId);
    if (!forced?.has(ruleId)) return;
    forced.delete(ruleId);
    if (!forced.size) this.#forcedRuleIdsByGroup.delete(sourceGroupId);
    let targetForced = this.#forcedRuleIdsByGroup.get(targetGroupId);
    if (!targetForced) {
      targetForced = new Set<string>();
      this.#forcedRuleIdsByGroup.set(targetGroupId, targetForced);
    }
    targetForced.add(ruleId);
  }

  syncRuleDeletion(groupIndex: number, ruleIndex: number) {
    if (!this.searchActive) return;
    const targetIndex = this.visibleGroups.findIndex((entry) => entry.group_index === groupIndex);
    if (targetIndex === -1) return;
    const target = this.visibleGroups[targetIndex];
    if (!target?.ruleIndices) return;

    const ruleIndices = target.ruleIndices;
    let write = 0;
    for (let i = 0; i < ruleIndices.length; i++) {
      const index = ruleIndices[i];
      if (index === ruleIndex) continue;
      ruleIndices[write] = index > ruleIndex ? index - 1 : index;
      write += 1;
    }

    if (write === 0) {
      this.visibleGroups.splice(targetIndex, 1);
      return;
    }

    ruleIndices.length = write;
    target.ruleIndices = ruleIndices;
    this.visibleGroups[targetIndex] = target;
  }

  #resetForcedVisibility(searchKey: string) {
    if (!this.#forcedSearchKey) return;
    if (this.#forcedSearchKey !== searchKey) {
      this.#forcedGroupIds.clear();
      this.#forcedRuleIdsByGroup.clear();
      this.#forcedSearchKey = "";
    }
  }

  #clearSearchMatches() {
    this.searchMatchedGroupIds = new Set();
    this.searchRuleMatchMaskById = new Map();
  }

  #splitSearchHighlightSegments(
    value: string,
    query: string,
  ): SearchHighlightSegment[] | undefined {
    if (!value || !query) return undefined;

    const source = `${value}`;
    const needle = query.trim().toLowerCase();
    if (!needle) return undefined;

    const haystack = source.toLowerCase();
    const needleLength = needle.length;

    let cursor = 0;
    let matchIndex = haystack.indexOf(needle, cursor);
    if (matchIndex === -1) return undefined;

    const segments: SearchHighlightSegment[] = [];

    while (matchIndex !== -1) {
      if (matchIndex > cursor) {
        segments.push({ text: source.slice(cursor, matchIndex), matched: false });
      }

      const matchEnd = matchIndex + needleLength;
      segments.push({ text: source.slice(matchIndex, matchEnd), matched: true });

      cursor = matchEnd;
      matchIndex = haystack.indexOf(needle, cursor);
    }

    if (cursor < source.length) {
      segments.push({ text: source.slice(cursor), matched: false });
    }

    return segments;
  }

  #cancelSearchIndexBuild() {
    this.#searchIndexBuildToken += 1;
  }

  #startSearchIndexBuild(incrementToken = true) {
    if (incrementToken) {
      this.#searchIndexBuildToken += 1;
    }

    if (this.#searchIndexBuilding) return;
    void this.#buildSearchIndex(this.#searchIndexBuildToken);
  }

  async #buildSearchIndex(token: number) {
    if (!this.searchActive) return;

    this.#searchIndexBuilding = true;
    const revision = this.dataRevision;
    const groups = this.data;
    const total = groups.length;
    const nextIndex = new Array<SearchIndexGroup>(total);

    const now = () => (typeof performance !== "undefined" ? performance.now() : Date.now());
    let lastYield = now();

    const maybeYield = async () => {
      if (now() - lastYield < 8) return;
      await this.#yieldToMain();
      lastYield = now();
    };

    const abortIfStale = () => token !== this.#searchIndexBuildToken || !this.searchActive;

    for (let i = 0; i < total; i++) {
      if (abortIfStale()) {
        this.#searchIndexBuilding = false;
        if (this.searchActive && token !== this.#searchIndexBuildToken) {
          this.#startSearchIndexBuild(false);
        }
        return;
      }

      const group = groups[i];
      const rules = group.rules;
      const rulesCount = rules.length;
      const indexedRules = new Array<SearchIndexRule>(rulesCount);

      for (let r = 0; r < rulesCount; r++) {
        const rule = rules[r];
        indexedRules[r] = {
          id: rule.id,
          patternLower: (rule.rule || "").toLowerCase(),
          commentLower: (rule.comment || "").toLowerCase(),
        };
        if ((r & 31) === 0) {
          await maybeYield();
          if (abortIfStale()) {
            this.#searchIndexBuilding = false;
            if (this.searchActive && token !== this.#searchIndexBuildToken) {
              this.#startSearchIndexBuild(false);
            }
            return;
          }
        }
      }

      nextIndex[i] = {
        id: group.id,
        nameLower: (group.name || "").toLowerCase(),
        rules: indexedRules,
      };

      if ((i & 7) === 0) {
        await maybeYield();
      }
    }

    if (abortIfStale()) {
      this.#searchIndexBuilding = false;
      if (this.searchActive && token !== this.#searchIndexBuildToken) {
        this.#startSearchIndexBuild(false);
      }
      return;
    }

    if (this.dataRevision !== revision) {
      this.#searchIndexBuilding = false;
      if (this.searchActive) {
        this.#startSearchIndexBuild(false);
      }
      return;
    }

    this.searchIndex = nextIndex;
    this.searchIndexRevision = revision;
    this.#searchIndexBuilding = false;

    if (this.normalizedSearch) {
      this.performSearch();
    } else {
      this.searchPending = false;
    }
  }

  performSearch() {
    const query = this.normalizedSearch;
    this.#resetForcedVisibility(query);

    if (!query) {
      this.visibleGroups = this.data.map((_, index) => ({
        group_index: index,
        ruleIndices: null,
      }));
      this.#clearSearchMatches();
      this.searchPending = false;
      return;
    }

    if (this.searchIndexRevision !== this.dataRevision) {
      this.#clearSearchMatches();
      this.searchPending = true;
      return;
    }

    const nextVisible: VisibleGroup[] = [];
    const matchedGroupIds = new Set<string>();
    const ruleMatchMaskById = new Map<string, number>();
    const searchIndex = this.searchIndex;
    const len = searchIndex.length;

    for (let i = 0; i < len; i++) {
      const indexedGroup = searchIndex[i];
      const isForcedGroup = this.#forcedGroupIds.has(indexedGroup.id);
      const isGroupMatchedByName = indexedGroup.nameLower.includes(query);

      if (isForcedGroup || isGroupMatchedByName) {
        if (isGroupMatchedByName) {
          matchedGroupIds.add(indexedGroup.id);
        }
        nextVisible.push({ group_index: i, ruleIndices: null });
        continue;
      }

      const matchedRuleIndices: number[] = [];
      const forcedRules = this.#forcedRuleIdsByGroup.get(indexedGroup.id);
      const rules = indexedGroup.rules;
      const rulesLen = rules.length;

      for (let r = 0; r < rulesLen; r++) {
        const indexedRule = rules[r];
        let matchMask = 0;
        if (indexedRule.patternLower.includes(query)) {
          matchMask |= RULE_SEARCH_MATCH_PATTERN;
        }
        if (indexedRule.commentLower.includes(query)) {
          matchMask |= RULE_SEARCH_MATCH_COMMENT;
        }

        if (forcedRules?.has(indexedRule.id) || matchMask !== 0) {
          matchedRuleIndices.push(r);
          if (matchMask !== 0) {
            ruleMatchMaskById.set(indexedRule.id, matchMask);
          }
        }
      }

      if (matchedRuleIndices.length > 0) {
        nextVisible.push({ group_index: i, ruleIndices: matchedRuleIndices });
      }
    }

    this.visibleGroups = nextVisible;
    this.searchMatchedGroupIds = matchedGroupIds;
    this.searchRuleMatchMaskById = ruleMatchMaskById;
    this.searchPending = false;
  }

  #searchRuns = 0;

  async #runSearch() {
    this.#searchRuns += 1;
    try {
      await this.#runSearchOnce();
    } finally {
      this.#searchRuns -= 1;
    }
  }

  async #runSearchOnce() {
    const query = this.normalizedSearch;
    this.performSearch();

    const listMatched = await this.lists.searchLists();
    if (!listMatched.size) return;
    if (this.normalizedSearch !== query) return;
    if (!this.searchActive) return;

    const present = new Set(
      this.visibleGroups.map((entry) => this.data[entry.group_index]?.id).filter(Boolean),
    );
    let changed = false;
    const next = [...this.visibleGroups];
    for (const id of listMatched) {
      if (present.has(id)) continue;
      const index = this.data.findIndex((group) => group.id === id);
      if (index === -1) continue;
      next.push({ group_index: index, ruleIndices: [] });
      changed = true;
    }
    if (!changed) return;
    next.sort((a, b) => a.group_index - b.group_index);
    this.visibleGroups = next;
  }

  #saving = false;
  #saves = 0;

  #hasEdits() {
    return this.tracker.isDirty || this.lists.hasPendingEdits;
  }

  #outsideWrite = (_method: string, url: string) => {
    if (this.#saving || !this.dataLoaded || this.#hasEdits()) return;
    if (!OUTSIDE_WRITE.test(url)) return;
    void this.mount({ ifClean: true });
  };

  async #daemonGroups(): Promise<Group[]> {
    const answer = await fetcher.get<{ groups?: unknown }>("/groups?with_rules=true");
    if (Array.isArray(answer?.groups)) return answer.groups as Group[];
    toast.error(t("Request failed"));
    throw new Error("the groups answer has no groups");
  }

  async saveChanges() {
    if (this.#saving) return;
    const blocker = this.saveBlocker;
    if (blocker === "rules") {
      this.revealInvalidRule();
      return;
    }
    if (blocker === "list-url") {
      await this.revealListUrlError();
      return;
    }
    if (blocker === "list-sync") {
      this.revealSyncingList();
      return;
    }
    const dropped = this.dropBlankRules();
    if (dropped > 0) {
      toast.info(t("Empty rules removed: {count}").replace("{count}", () => String(dropped)));
    }
    if (!this.canSave) return;
    if (this.#saving) return;
    this.#saving = true;
    this.#saves++;
    this.groupFieldError = null;
    overlay.show(t("saving changes..."));

    let current = $state.snapshot(this.data) as Group[];
    let bodyGroups: Group[];
    let daemon: Group[];
    try {
      daemon = await this.#daemonGroups();
      bodyGroups = mergeOutside(current, this.tracker.baseline, daemon);
    } catch (error) {
      console.error(error);
      overlay.hide();
      this.#saving = false;
      return;
    }
    const full = new Map(current.map((g) => [g.id, g]));
    current = bodyGroups.map((g) => {
      const was = full.get(g.id);
      if (!was) return g;
      const out: Group = {
        ...g,
        lists: (g.lists ?? []).map((list) => {
          const full = was.lists?.find((item) => item.id === list.id);
          return full ? { ...full, ...list } : list;
        }),
      };
      return was.resolver ? { ...out, resolver: was.resolver } : out;
    });
    const edits = current.flatMap((group) =>
      this.lists
        .groupRuleEdits(group.id)
        .map((edit) => ({ id: group.id, listId: edit.listId, rules: edit.rules })),
    );

    const daemonUrls = new Map(
      Array.from(this.#listMetaBaseline, ([key, baseline]) => [key, baseline.daemonUrl]),
    );

    const save = (last: boolean) => (last ? "?save=true" : "");
    let landed = 0;
    try {
      const putTicket = this.#liveTicket();
      const icons = edits.length === 0 ? iconOnlyChanges(bodyGroups, daemon) : null;
      let answer: { groups?: any[] };
      if (icons) {
        let left = icons.size;
        for (const [id, icon] of icons) {
          await fetcher.put(`/groups/${id}/icon${save(--left === 0)}`, { icon: icon ?? null });
          landed++;
        }
        answer = {
          groups: daemon.map((g) => ({ ...g, icon: icons.has(g.id) ? icons.get(g.id) : g.icon })),
        };
      } else {
        answer = await fetcher.put<{ groups?: any[] }>(`/groups${save(edits.length === 0)}`, {
          groups: bodyGroups.map((g) => ({ ...g, icon: g.icon ?? null, check: g.check ?? null })),
        });
        landed++;
      }
      if (answer?.groups) this.#takeLive(answer.groups, putTicket);

      const replaced = new Set<string>();
      for (const record of answer?.groups ?? []) {
        for (const item of record?.lists ?? []) {
          const state = item?.sync?.state;
          if (state !== "queued" && state !== "fetching") continue;
          const key = listKey(record.id, item.id);
          const repointed = daemonUrls.get(key) !== item.url;
          if (this.lists.adoptQueuedSync(record.id, item, repointed)) replaced.add(key);
        }
      }

      const patches = edits.filter((edit) => !replaced.has(listKey(edit.id, edit.listId)));
      if (edits.length > 0 && patches.length === 0) {
        await fetcher.post("/system/config/save", {});
      }
      for (let i = 0; i < patches.length; i++) {
        const edit = patches[i];
        await fetcher.patch(
          `/groups/${edit.id}/lists/${edit.listId}/rules${save(i === patches.length - 1)}`,
          {
            rules: edit.rules,
          },
        );
        landed++;
      }

      const answerById = new Map((answer.groups ?? []).map((g: any) => [g.id, g]));
      const saved = current.map((sent) => {
        const rules = answerById.get(sent.id)?.rules;
        const group = Array.isArray(rules) ? { ...sent, rules } : sent;
        const withResolver = answerById.get(group.id)?.resolver
          ? { ...group, resolver: answerById.get(group.id).resolver }
          : group;
        if (!withResolver.lists?.length) return withResolver;
        const live = this.data.find((g) => g.id === group.id);
        const fresh = live ? ($state.snapshot(live) as Group) : undefined;
        return {
          ...withResolver,
          lists: withResolver.lists.map((list) => {
            const now = fresh?.lists?.find((item) => item.id === list.id);
            return {
              id: list.id,
              url: list.url,
              interval: list.interval,
              fetchVia: effectiveFetchVia(withResolver.interface, list),
              rulesTotal: now?.rulesTotal ?? list.rulesTotal,
              lastUpdate: now?.lastUpdate ?? list.lastUpdate,
              sync: now?.sync ?? list.sync,
            };
          }),
        };
      });
      this.tracker.reset(saved);
      this.acceptedRegex = acceptedRegexes(saved);
      this.lists.acknowledgeAllSaved();
      this.resetListMetaBaseline(current, { saved: true });
      setKnownGroups(current);
      overlay.hide();
      toast.success(t("Saved"));
    } catch (error) {
      this.groupFieldError = groupRefusal(error);
      const answered = error instanceof HttpError;
      if (landed > 0 || !answered) {
        try {
          await fetcher.post("/system/config/save", {});
        } catch (saveError) {
          console.error(saveError);
        }
      }
      overlay.hide();
    } finally {
      this.#saving = false;
    }
  }

  #openGroup(groupId: string) {
    const index = this.data.findIndex((group) => group.id === groupId);
    if (index < 0) return false;
    if (this.searchActive) {
      this.forceVisibleGroup(groupId);
      this.performSearch();
    }
    this.renderGroupsLimit = Math.max(this.renderGroupsLimit, index + 1);
    this.open_state[groupId] = true;
    return true;
  }

  revealListUrlError = async () => {
    const key = this.listUrlErrors.keys().next().value;
    if (key === undefined) return;
    toast.error(t("Fix the highlighted list address before saving"));
    if (groupPrefs.current.compact) groupPrefs.current.compact = false;
    const [groupId] = key.split("/");
    if (!this.#openGroup(groupId)) return;
    await tick();
    const input = document.querySelector<HTMLInputElement>(
      `input.list-url-input[data-list-key="${key}"]`,
    );
    input?.scrollIntoView({ block: "center" });
    input?.focus();
  };

  revealSyncingList = () => {
    const group = this.lists.syncBlockingSave;
    toast.error(t("Save once the list finishes syncing"));
    if (group) this.#openGroup(group.id);
  };

  revealInvalidRule = () => {
    const first = this.data.find((group) => this.invalidRules.has(group.id));
    const ruleId = first && this.invalidRules.get(first.id)?.[0];
    if (!first || !ruleId) return;
    toast.error(t("Fill in or fix the highlighted rules before saving"));
    this.requestDuplicateRuleFocus(first.id, ruleId);
  };

  #sortDuplicateConflicts(conflicts: GroupDuplicateConflict[]) {
    conflicts.sort((a, b) => {
      const byKey = a.duplicateKey.localeCompare(b.duplicateKey);
      if (byKey !== 0) return byKey;

      if (a.inCurrentGroup !== b.inCurrentGroup) {
        return a.inCurrentGroup ? 1 : -1;
      }
      const byGroup = (a.groupName || "").localeCompare(b.groupName || "");
      if (byGroup !== 0) return byGroup;
      const byPattern = (a.rulePattern || "").localeCompare(b.rulePattern || "");
      if (byPattern !== 0) return byPattern;
      return a.ruleId.localeCompare(b.ruleId);
    });
  }

  #computeDuplicates(): DuplicateComputationResult {
    const groups: OverlapGroup[] = this.data.map((group) => ({
      id: group.id,
      name: group.name,
      enable: group.enable,
      devices: group.devices,
      rules: [
        ...group.rules,
        ...(group.lists ?? []).flatMap(
          (list) => (this.lists.pageState[listKey(group.id, list.id)]?.rules ?? []) as Rule[],
        ),
      ],
    }));
    const ruleOverlaps = computeOverlaps(groups);
    const ruleById = new Map<string, Rule>();
    const copies = new Map<string, number>();
    for (const group of groups) {
      for (const rule of group.rules) {
        ruleById.set(rule.id, rule);
        if (rule.rule.trim()) copies.set(ruleKey(rule), (copies.get(ruleKey(rule)) ?? 0) + 1);
      }
    }

    const duplicateRules = new Set<string>();
    const duplicateGroups = new Set<string>();
    const duplicateRuleKeys = new Map<string, string>();
    const duplicateConflictsByGroup = new Map<string, GroupDuplicateConflict[]>();

    for (const group of groups) {
      const conflicts = new Map<string, GroupDuplicateConflict>();
      const add = (rule: Rule, groupId: string, groupName: string, kind: OverlapKind) => {
        const key = ruleKey(rule);
        duplicateRules.add(rule.id);
        duplicateRuleKeys.set(rule.id, key);
        if (conflicts.has(rule.id)) return;
        conflicts.set(rule.id, {
          ruleId: rule.id,
          rulePattern: rule.rule,
          ruleType: rule.type,
          groupId,
          groupName,
          inCurrentGroup: groupId === group.id,
          duplicateKey: key,
          totalRulesWithSameKey: copies.get(key) ?? 0,
          kind,
        });
      };
      const marked = group.rules.filter((rule) => ruleOverlaps.has(rule.id));
      for (const rule of marked) {
        add(rule, group.id, group.name, ruleOverlaps.get(rule.id)!.kind);
      }
      for (const rule of marked) {
        const overlap = ruleOverlaps.get(rule.id)!;
        const named = ruleById.get(overlap.ruleId);
        if (named) add(named, overlap.groupId, overlap.groupName, overlap.kind);
      }
      if (conflicts.size === 0) continue;
      const list = [...conflicts.values()];
      this.#sortDuplicateConflicts(list);
      duplicateGroups.add(group.id);
      duplicateConflictsByGroup.set(group.id, list);
    }

    return {
      duplicateRules,
      duplicateGroups,
      duplicateRuleKeys,
      duplicateConflictsByGroup,
      ruleOverlaps,
    };
  }

  #applyDuplicateComputation(result: DuplicateComputationResult) {
    this.duplicateRuleIds = result.duplicateRules;
    this.duplicateGroupIds = result.duplicateGroups;
    this.duplicateRuleKeys = result.duplicateRuleKeys;
    this.duplicateConflictsByGroup = result.duplicateConflictsByGroup;
    this.ruleOverlaps = result.ruleOverlaps;
    this.#syncActiveDuplicateKey();
  }

  #syncActiveDuplicateKey() {
    if (this.highlightedRuleId && !this.duplicateRuleIds.has(this.highlightedRuleId)) {
      this.highlightedRuleId = null;
    }

    if (!this.activeDuplicateKey) return;

    for (const ruleId of this.duplicateRuleIds) {
      if (this.duplicateRuleKeys.get(ruleId) === this.activeDuplicateKey) {
        return;
      }
    }

    this.activeDuplicateKey = null;
    this.duplicateHighlightPinned = false;
  }

  #resolveDuplicateKey(ruleId: string) {
    const key = this.duplicateRuleKeys.get(ruleId);
    if (!key || !this.duplicateRuleIds.has(ruleId)) {
      return null;
    }
    return key;
  }

  refreshDuplicateRuleIds = () => {
    if (this.#duplicateRuleIdsTimer) {
      clearTimeout(this.#duplicateRuleIdsTimer);
      this.#duplicateRuleIdsTimer = null;
    }
    this.#applyDuplicateComputation(this.#computeDuplicates());
  };

  scheduleDuplicateRuleIdsRefresh = (delayMs = 120) => {
    if (typeof window === "undefined") {
      this.refreshDuplicateRuleIds();
      return;
    }

    if (this.#duplicateRuleIdsTimer) {
      clearTimeout(this.#duplicateRuleIdsTimer);
    }

    this.#duplicateRuleIdsTimer = window.setTimeout(() => {
      this.#duplicateRuleIdsTimer = null;
      this.#applyDuplicateComputation(this.#computeDuplicates());
    }, delayMs);
  };

  ruleOverlap = (ruleId: string): RuleOverlap | undefined => this.ruleOverlaps.get(ruleId);
  overlapText = (overlap: RuleOverlap) => {
    const text =
      overlap.kind === "shadowed"
        ? t("Shadowed by group {group}")
        : t("Same rule in group {group} for other devices");
    return text.replace("{group}", () => overlap.groupName.trim() || t("Unnamed group"));
  };
  getRuleSearchMatchMask = (ruleId: string) => this.searchRuleMatchMaskById.get(ruleId) ?? 0;
  getSearchHighlightParts = (value: string, query: string): SearchHighlightSegment[] | undefined =>
    this.#splitSearchHighlightSegments(value, query);

  pinDuplicateByRuleId = (ruleId: string) => {
    const key = this.#resolveDuplicateKey(ruleId);
    if (!key) {
      this.activeDuplicateKey = null;
      this.duplicateHighlightPinned = false;
      return false;
    }
    this.activeDuplicateKey = key;
    this.duplicateHighlightPinned = true;
    return true;
  };

  setActiveDuplicateByRuleId = (ruleId: string) => {
    if (this.duplicateHighlightPinned) return;
    const key = this.#resolveDuplicateKey(ruleId);
    if (!key) {
      this.activeDuplicateKey = null;
      return;
    }
    this.activeDuplicateKey = key;
  };

  clearActiveDuplicateByRuleId = (ruleId: string) => {
    if (this.duplicateHighlightPinned || !this.activeDuplicateKey) return;
    const key = this.#resolveDuplicateKey(ruleId);
    if (!key || key === this.activeDuplicateKey) {
      this.activeDuplicateKey = null;
    }
  };

  togglePinnedDuplicateByRuleId = (ruleId: string) => {
    const key = this.#resolveDuplicateKey(ruleId);
    if (!key) {
      this.activeDuplicateKey = null;
      this.duplicateHighlightPinned = false;
      return;
    }
    if (this.duplicateHighlightPinned && this.activeDuplicateKey === key) {
      this.activeDuplicateKey = null;
      this.duplicateHighlightPinned = false;
      return;
    }
    this.pinDuplicateByRuleId(ruleId);
  };

  clearPinnedDuplicateHighlight = () => {
    if (!this.duplicateHighlightPinned) return;
    this.activeDuplicateKey = null;
    this.duplicateHighlightPinned = false;
  };

  highlightRuleTemporarily = (ruleId: string, durationMs = 2200) => {
    if (!this.duplicateRuleIds.has(ruleId)) return false;

    if (this.#highlightedRuleTimer) {
      clearTimeout(this.#highlightedRuleTimer);
      this.#highlightedRuleTimer = null;
    }

    const applyHighlight = () => {
      this.highlightedRuleId = ruleId;

      if (typeof window === "undefined") return;

      this.#highlightedRuleTimer = window.setTimeout(() => {
        this.#highlightedRuleTimer = null;
        if (this.highlightedRuleId === ruleId) {
          this.highlightedRuleId = null;
        }
      }, durationMs);
    };

    if (this.highlightedRuleId === ruleId) {
      this.highlightedRuleId = null;
      if (typeof window !== "undefined") {
        requestAnimationFrame(() => applyHighlight());
      } else {
        applyHighlight();
      }
      return true;
    }

    applyHighlight();

    return true;
  };

  isRuleHighlighted = (ruleId: string) => this.highlightedRuleId === ruleId;

  isRuleHighlightPinned = (ruleId: string) => this.isRuleHighlighted(ruleId);

  requestDuplicateRuleFocus = (groupId: string, ruleId: string) => {
    const groupIndex = this.data.findIndex((group) => group.id === groupId);
    if (groupIndex < 0) return false;

    if (this.searchActive) {
      this.forceVisibleRule(groupId, ruleId);
      this.performSearch();
    }

    this.renderGroupsLimit = Math.max(this.renderGroupsLimit, groupIndex + 1);
    this.open_state[groupId] = true;

    const nonce = (this.duplicateFocusRequest?.nonce ?? 0) + 1;
    this.duplicateFocusRequest = { groupId, ruleId, nonce };
    return true;
  };

  consumeDuplicateRuleFocus = (groupId: string, ruleId: string, nonce: number) => {
    const request = this.duplicateFocusRequest;
    if (!request) return;
    if (request.groupId !== groupId || request.ruleId !== ruleId || request.nonce !== nonce) return;
    this.duplicateFocusRequest = null;
  };

  getDuplicateConflictsForGroup = (groupId: string): GroupDuplicateConflict[] =>
    this.duplicateConflictsByGroup.get(groupId) ?? [];

  markDataRevision = () => {
    this.dataRevision += 1;
    this.scheduleDuplicateRuleIdsRefresh();
  };

  async addRuleToGroup(group_index: number, rule: Rule, focus = false) {
    const group = this.data[group_index];
    if (!group) return;
    group.rules.unshift(rule);
    this.markDataRevision();
    if (this.searchActive) {
      this.forceVisibleRule(group.id, rule.id);
    }
    if (!focus) return;
    await tick();
    const el = document.querySelector(
      `.rule[data-group-uuid="${group.id}"][data-uuid="${rule.id}"]`,
    );
    if (el) {
      el.querySelector<HTMLInputElement>("div.name input")?.focus();
      el.querySelector<HTMLInputElement>("div.pattern input.pattern-input")?.classList.add(
        "invalid",
      );
    }
  }

  dropBlankRules(): number {
    let dropped = 0;
    this.data.forEach((group, groupIndex) => {
      for (let i = group.rules.length - 1; i >= 0; i--) {
        if (!ruleIsBlank(group.rules[i])) continue;
        this.deleteRuleFromGroup(groupIndex, i);
        dropped++;
      }
    });
    return dropped;
  }

  deleteRuleFromGroup = (group_index: number, rule_index: number) => {
    const group = this.data[group_index];
    if (!group) return;
    const removed = group.rules[rule_index];
    group.rules.splice(rule_index, 1);
    if (removed) {
      this.removeForcedRule(group.id, removed.id);
    }
    this.syncRuleDeletion(group_index, rule_index);
    this.markDataRevision();
  };

  changeRuleIndex(
    from_group_index: number,
    from_rule_index: number,
    to_group_index: number,
    to_rule_index: number,
    to_rule_id?: string,
    insert: "before" | "after" = "before",
  ) {
    const sourceGroup = this.data[from_group_index];
    const targetGroup = this.data[to_group_index];

    if (!sourceGroup || !targetGroup) return;

    const isSameGroup = from_group_index === to_group_index;

    const sourceRules = sourceGroup.rules;
    const targetRules = targetGroup.rules;

    if (!sourceRules.length) return;

    const fromIndex = clamp(from_rule_index, 0, sourceRules.length - 1);
    const [movedRule] = sourceRules.splice(fromIndex, 1);
    if (!movedRule) return;

    if (!isSameGroup) {
      this.moveForcedRule(sourceGroup.id, targetGroup.id, movedRule.id);
    }

    let anchorIndex =
      to_rule_id && to_rule_id.length > 0 ? targetRules.findIndex((r) => r.id === to_rule_id) : -1;

    if (anchorIndex === -1 && targetRules.length > 0) {
      anchorIndex = clamp(to_rule_index, 0, targetRules.length - 1);
      if (isSameGroup && fromIndex < anchorIndex) {
        anchorIndex -= 1;
      }
    }

    let insertIndex: number;
    if (anchorIndex === -1) {
      insertIndex = insert === "after" ? targetRules.length : 0;
    } else {
      insertIndex = insert === "after" ? anchorIndex + 1 : anchorIndex;
    }

    insertIndex = clamp(insertIndex, 0, targetRules.length);
    targetRules.splice(insertIndex, 0, movedRule);

    this.markDataRevision();
  }

  changeGroupIndex(from_index: number, to_index: number, insert: "before" | "after" = "before") {
    if (from_index === to_index && insert !== "after") return;

    if (from_index < 0 || from_index >= this.data.length) return;

    const group = this.data[from_index];
    if (!group) return;

    this.data.splice(from_index, 1);

    let target = insert === "after" ? to_index + 1 : to_index;

    if (from_index < target) target -= 1;

    if (target < 0) target = 0;
    if (target > this.data.length) target = this.data.length;

    this.data.splice(target, 0, group);
    this.markDataRevision();
  }

  draggedIds(id: string): string[] {
    if (!this.isSelected(id)) return [id];
    const shown = new Set(this.#shownIds);
    return this.selection.filter((selected) => shown.has(selected));
  }

  handleGroupSlotDrop = (source: GroupDragData, target: GroupDropSlotData) => {
    const { group_index: from_index } = source;
    const { group_index: to_index, insert } = target;
    if (this.isSelected(source.group_id)) {
      const slotId = this.data[to_index]?.id;
      if (slotId === undefined) return;
      const moving = new Set(this.draggedIds(source.group_id));
      const moved = moveBlock(this.data, moving, slotId, insert);
      if (moved.every((group, index) => group.id === this.data[index].id)) return;
      this.data.splice(0, this.data.length, ...moved);
      this.markDataRevision();
      return;
    }
    if (from_index === to_index && insert !== "after") return;
    this.changeGroupIndex(from_index, to_index, insert);
  };

  get canAdd() {
    return this.dataLoaded && !this.fetchError;
  }

  async addGroup() {
    if (!this.canAdd) return;
    const group = defaultGroup();
    this.data.unshift(group);
    this.open_state[group.id] = true;
    this.markDataRevision();
    if (this.searchActive) {
      this.forceVisibleGroup(group.id);
    }
    await this.addRuleToGroup(0, defaultRule(), false);
    await tick();
    const el = document.querySelector(`.group-header[data-group-index="0"]`);
    el?.querySelector<HTMLInputElement>("input.group-name")?.focus();
  }

  setListUrl(groupId: string, listId: string, url: string) {
    const list = this.data.find((g) => g.id === groupId)?.lists?.find((l) => l.id === listId);
    if (!list || list.url === url) return;
    list.url = url;
    this.markDataRevision();
  }

  setListInterval(groupId: string, listId: string, interval: number) {
    const list = this.data.find((g) => g.id === groupId)?.lists?.find((l) => l.id === listId);
    if (!list || list.interval === interval) return;
    list.interval = interval;
    this.markDataRevision();
  }

  setGroupInterval(groupId: string, interval: number) {
    for (const list of this.data.find((g) => g.id === groupId)?.lists ?? []) {
      this.setListInterval(groupId, list.id, interval);
    }
  }

  async createGroupFromDialog(payload: GroupDialogPayload) {
    if (!this.canAdd) return;
    const group: Group = {
      id: randomId(),
      name: payload.name,
      ...(payload.icon ? { icon: payload.icon } : {}),
      interface: payload.interface,
      enable: true,
      devices: payload.devices,
      resolve: { ...payload.resolve },
      cloudflare: payload.cloudflare,
      ...(payload.check ? { check: payload.check } : {}),
      rules: [],
      lists: [],
    };
    for (const item of payload.lists ?? []) group.lists.push(newList(group.lists, item));
    if (payload.position === "start") this.data.unshift(group);
    else this.data.push(group);
    this.open_state[group.id] = true;
    this.markDataRevision();
    if (this.searchActive) {
      this.forceVisibleGroup(group.id);
    }
    await tick();
    document
      .querySelector<HTMLInputElement>(`.group[data-uuid="${group.id}"] input.group-name`)
      ?.focus();
  }

  async createBlockGroup(name: string, devices: DeviceSelector): Promise<string> {
    if (!this.canAdd) return "";
    const group: Group = {
      id: randomId(),
      name,
      interface: "block",
      block: "null",
      enable: true,
      devices: { allow: [...devices.allow], deny: [...devices.deny] },
      resolve: DEFAULT_RESOLVE(),
      cloudflare: false,
      rules: [],
      lists: [],
    };
    this.data.unshift(group);
    this.open_state[group.id] = true;
    this.markDataRevision();
    if (this.searchActive) this.forceVisibleGroup(group.id);
    return group.id;
  }

  async blockName(groupId: string, name: string) {
    const index = this.data.findIndex((g) => g.id === groupId);
    if (index < 0) return;
    const held = this.data[index].rules.find((r) => r.type === "domain" && r.rule === name);
    if (held) {
      if (!held.enable) {
        held.enable = true;
        this.markDataRevision();
      }
      return;
    }
    await this.addRuleToGroup(index, { enable: true, id: randomId(), rule: name, type: "domain" });
  }

  updateGroupFromDialog(groupIndex: number, payload: GroupDialogPayload) {
    const group = this.data[groupIndex];
    if (!group) return;
    let changed = false;

    if (group.name !== payload.name) {
      group.name = payload.name;
      changed = true;
    }
    if (group.icon !== payload.icon) {
      if (payload.icon) group.icon = payload.icon;
      else delete group.icon;
      changed = true;
    }
    if (JSON.stringify(group.interface) !== JSON.stringify(payload.interface)) {
      group.interface = payload.interface;
      changed = true;
    }
    if (!deviceSelectorsEqual(group.devices, payload.devices)) {
      group.devices = payload.devices;
      changed = true;
    }
    if (!resolveEqual(group.resolve, payload.resolve)) {
      group.resolve = { ...payload.resolve };
      changed = true;
    }
    if (group.cloudflare !== payload.cloudflare) {
      group.cloudflare = payload.cloudflare;
      changed = true;
    }
    if ((group.check ?? "") !== (payload.check ?? "")) {
      if (payload.check) group.check = payload.check;
      else delete group.check;
      changed = true;
    }

    if (payload.lists) {
      const was = group.lists ?? [];
      const wanted = new Set(payload.lists.map((item) => item.id));
      for (const list of was) {
        if (wanted.has(list.id)) continue;
        this.lists.forgetList(group.id, list.id);
        this.#forgetListMeta(group.id, list.id);
      }
      const next: GroupList[] = [];
      for (const item of payload.lists) {
        const live = item.id === undefined ? undefined : was.find((l) => l.id === item.id);
        if (!live) {
          next.push(newList([...was, ...next], item));
          continue;
        }
        if (live.url !== item.url) {
          live.url = item.url;
          changed = true;
        }
        if (live.interval !== item.interval) {
          live.interval = item.interval;
          changed = true;
        }
        if ((live.fetchVia ?? "wan") !== (item.fetchVia ?? "wan")) {
          live.fetchVia = item.fetchVia ?? "wan";
          changed = true;
        }
        next.push(live);
      }
      if (next.length !== was.length || next.some((list, i) => list !== was[i])) {
        group.lists = next;
        changed = true;
      }
    }

    if (changed) this.markDataRevision();
  }

  deleteGroup = async (index: number) => {
    const group = this.data[index];
    if (!group) return;
    const n = group.rules.length;
    const ok = await ask({
      tone: "danger",
      title: t("Delete group «{name}»?").replace("{name}", () => groupTitle(group)),
      message: counted(
        n,
        locale.current,
        t("The group and its {n} rule go away once you save."),
        t("The group and its {n} rules go away once you save. (2-4)"),
        t("The group and its {n} rules go away once you save."),
      ),
      confirm: t("Delete"),
    });
    if (!ok) return;
    const at = this.data.findIndex((g) => g.id === group.id);
    if (at < 0) return;
    this.#removeGroupAt(at);
    this.markDataRevision();
  };

  #removeGroupAt(index: number) {
    const removed = this.data[index];
    this.data.splice(index, 1);
    if (removed) {
      this.removeForcedGroup(removed.id);
      delete this.open_state[removed.id];
      this.lists.forget(removed.id);
      this.#forgetListMeta(removed.id);
      if (this.selectedIds.includes(removed.id)) {
        this.selectedIds = this.selectedIds.filter((id) => id !== removed.id);
      }
    }
  }

  cloneGroupWithNewIds(group: Group): Group {
    return cloneGroupWithNewIdsData(group);
  }

  sortGroupRules(groupIndex: number, direction: SortDirection) {
    const group = this.data[groupIndex];
    if (!group) return false;
    sortGroupRulesData(group, direction);
    this.markDataRevision();
    return true;
  }

  restoreGroupRulesOrder(groupIndex: number, ruleIds: string[]) {
    const group = this.data[groupIndex];
    if (!group) return false;

    const restored = restoreGroupRulesOrderData(group, ruleIds);
    if (!restored) return false;
    this.markDataRevision();
    return true;
  }

  toConfigPayload() {
    return toConfigPayloadData($state.snapshot(this.data));
  }

  async cloneGroupsWithNewIds(groups: Group[]) {
    return cloneGroupsWithNewIdsData(
      groups,
      () => this.#yieldToMain(),
      IMPORT_GROUPS_CLONE_CHUNK_SIZE,
    );
  }

  async addGroups(groups: Group[]) {
    if (!groups.length || !this.canAdd) return;
    await prependGroupsData(
      this.data,
      this.open_state,
      groups,
      () => this.#yieldToMain(),
      IMPORT_GROUPS_INSERT_CHUNK_SIZE,
    );
    this.markDataRevision();
  }

  async overwriteGroups(groups: Group[]) {
    this.finishedGroupsCount = 0;
    this.renderGroupsLimit = 1;
    for (const removed of this.data) {
      this.lists.forget(removed.id);
      this.#forgetListMeta(removed.id);
    }
    this.data.splice(0, this.data.length);
    this.open_state = {};
    await this.addGroups(groups);
    if (!groups.length) {
      this.markDataRevision();
    }
  }

  async addRulesToGroup(groupIndex: number, rules: Rule[]) {
    const group = this.data[groupIndex];
    if (!group || !rules.length) return;

    await prependRulesData(group, rules, () => this.#yieldToMain(), IMPORT_RULES_CHUNK_SIZE);
    this.markDataRevision();
  }

  async #yieldToMain() {
    if (typeof window === "undefined") return;
    await new Promise<void>((resolve) => {
      window.setTimeout(resolve, 0);
    });
  }

  handleGroupFinished = () => {
    this.finishedGroupsCount += 1;
  };

  scheduleGroupsNext() {
    if (typeof window === "undefined") return;
    if (this.renderGroupsTimeout) return;
    if (this.renderGroupsLimit >= this.data.length) return;

    this.renderGroupsTimeout = window.setTimeout(() => {
      this.renderGroupsTimeout = null;
      if (this.searchActive) {
        this.renderGroupsLimit = this.data.length;
        return;
      }
      this.renderGroupsLimit = Math.min(this.renderGroupsLimit + 2, this.data.length);
      this.scheduleGroupsNext();
    }, 15);
  }
}
