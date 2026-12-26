import { answerMode, BLOCK, DNS, HOSTS, takesAnswers } from "../../data/iface-choices";
import {
  configFrom,
  DEFAULT_RESOLVE,
  ruleTakesPorts,
  syncIdle,
  type Group,
  type Rule,
} from "../../types";
import { randomId } from "../../utils/random-id";
import { cleanComment } from "../../utils/rule-comment";
import { sortRules, type SortDirection } from "../../utils/rule-sorter";
import { hasGroupResolver } from "./resolve-choice";

export type YieldToMain = () => Promise<void>;

export function groupsFromFile(fileName: string, text: string): Group[] {
  const foreign = fileName.toLowerCase().endsWith(".mtrickle");
  const raw = JSON.parse(text);
  for (const group of Array.isArray(raw?.groups) ? raw.groups : []) {
    for (const rule of Array.isArray(group?.rules) ? group.rules : []) {
      if (!rule || typeof rule !== "object") continue;
      const comment = cleanComment(foreign ? rule.name : rule.comment);
      if (comment === undefined || (foreign && comment === rule.rule)) delete rule.comment;
      else rule.comment = comment;
    }
  }
  const groups = configFrom(raw).groups ?? [];
  return foreign ? groups.reverse() : groups;
}

export type OldLists = { count: number; urls: string[] };

export function oldListsOf(text: string): OldLists {
  const raw = JSON.parse(text);
  const urls: string[] = [];
  let count = 0;
  for (const group of Array.isArray(raw?.groups) ? raw.groups : []) {
    if (!group || typeof group !== "object" || !("list" in group) || "lists" in group) continue;
    const list = group.list;
    if (list === null || list === undefined) continue;
    if (urls.length < 3) urls.push(typeof list?.url === "string" ? list.url.slice(0, 200) : "?");
    count++;
  }
  return { count, urls };
}

export function cloneGroupWithNewIds(group: Group): Group {
  return {
    ...group,
    id: randomId(),
    resolve: { ...(group.resolve ?? DEFAULT_RESOLVE()) },
    resolver: undefined,
    rules: group.rules.map((rule) => ({
      ...rule,
      id: randomId(),
    })),
    lists: (group.lists ?? []).map((list) => ({
      id: randomId(),
      url: list.url,
      interval: list.interval,
      fetchVia: list.fetchVia,
      lastUpdate: 0,
      rulesTotal: 0,
      sync: syncIdle(),
    })),
  };
}

export async function cloneGroupsWithNewIds(
  groups: Group[],
  yieldToMain?: YieldToMain,
  chunkSize = 20,
) {
  const cloned: Group[] = [];
  const now =
    typeof performance !== "undefined" && typeof performance.now === "function"
      ? () => performance.now()
      : () => Date.now();
  let lastYieldAt = now();
  const maybeYield = async (force = false) => {
    if (!yieldToMain) return;
    if (force || now() - lastYieldAt > 8) {
      await yieldToMain();
      lastYieldAt = now();
    }
  };

  for (let i = 0; i < groups.length; i += chunkSize) {
    const end = Math.min(i + chunkSize, groups.length);
    for (let index = i; index < end; index++) {
      const source = groups[index];
      const clonedRules: Rule[] = [];

      for (let ruleIndex = 0; ruleIndex < source.rules.length; ruleIndex++) {
        clonedRules.push({
          ...source.rules[ruleIndex],
          id: randomId(),
        });
        if (ruleIndex < source.rules.length - 1) {
          await maybeYield();
        }
      }

      cloned.push({
        ...source,
        id: randomId(),
        resolve: { ...(source.resolve ?? DEFAULT_RESOLVE()) },
        resolver: undefined,
        rules: clonedRules,
      });

      if (index < groups.length - 1) {
        await maybeYield();
      }
    }
    if (end < groups.length) {
      await maybeYield(true);
    }
  }

  return cloned;
}

export async function prependGroups(
  target: Group[],
  openState: Record<string, boolean>,
  groups: Group[],
  yieldToMain?: YieldToMain,
  chunkSize = 25,
) {
  for (let end = groups.length; end > 0; end -= chunkSize) {
    const start = Math.max(0, end - chunkSize);
    const chunk = groups.slice(start, end);

    target.unshift(...chunk);
    for (let i = 0; i < chunk.length; i++) {
      openState[chunk[i].id] = true;
    }

    if (yieldToMain && start > 0) {
      await yieldToMain();
    }
  }
}

export async function prependRules(
  group: Group,
  rules: Rule[],
  yieldToMain?: YieldToMain,
  chunkSize = 300,
) {
  for (let end = rules.length; end > 0; end -= chunkSize) {
    const start = Math.max(0, end - chunkSize);
    const chunk = rules.slice(start, end);

    group.rules.unshift(...chunk);

    if (yieldToMain && start > 0) {
      await yieldToMain();
    }
  }
}

export function sortGroupRules(group: Group, direction: SortDirection) {
  const sorted = sortRules(group.rules, direction);
  group.rules.splice(0, group.rules.length, ...sorted);
}

export function restoreGroupRulesOrder(group: Group, ruleIds: string[]) {
  const ruleMap = new Map(group.rules.map((rule) => [rule.id, rule]));
  const orderedRules = ruleIds
    .map((id) => ruleMap.get(id))
    .filter((rule): rule is Rule => Boolean(rule));

  if (!orderedRules.length) return false;

  const orderedRuleIds = new Set(orderedRules.map((rule) => rule.id));
  const remainingRules = group.rules.filter((rule) => !orderedRuleIds.has(rule.id));

  group.rules.splice(0, group.rules.length, ...orderedRules, ...remainingRules);
  return true;
}

export function withoutStaleBlock<T extends { interface: string | string[]; block?: unknown }>(
  group: T,
): T {
  if (group.interface === BLOCK) return group;
  const { block: _block, ...rest } = group;
  return rest as T;
}

export function withoutStaleFallback<T extends { interface: string | string[]; resolve?: object }>(
  group: T,
): T {
  if (group.resolve === undefined || hasGroupResolver(group)) return group;
  const { fallback: _fallback, ...resolve } = group.resolve as { fallback?: unknown };
  return { ...group, resolve };
}

function onlyIface(iface: string | string[], name: string) {
  return iface === name || (Array.isArray(iface) && iface.length === 1 && iface[0] === name);
}

export function fetchesNothingThroughItself(iface: string | string[]) {
  return [BLOCK, DNS, HOSTS].some((name) => onlyIface(iface, name));
}

export function effectiveFetchVia(iface: string | string[], list: { fetchVia?: string }) {
  const via = list.fetchVia ?? "wan";
  return via === "group" && fetchesNothingThroughItself(iface) ? "wan" : via;
}

export function withoutStaleRouting<
  T extends {
    interface: string | string[];
    cloudflare?: boolean;
    lists?: { fetchVia?: string }[];
  },
>(group: T): T {
  if (!fetchesNothingThroughItself(group.interface)) return group;
  const { cloudflare: _cloudflare, lists, ...rest } = group;
  if (lists === undefined) return rest as T;
  return {
    ...rest,
    lists: lists.map((list) => (list.fetchVia === "group" ? { ...list, fetchVia: "wan" } : list)),
  } as T;
}

export function refusedListRows<R extends { key: string; fetchVia: string }>(
  error: string,
  rows: R[],
  missing: (row: R) => boolean,
): string[] {
  const named = /^group ".*" fetches a list through tunnel (\S+), which is not there$/s.exec(error);
  const hit = named ? rows.filter((row) => row.fetchVia === named[1]) : [];
  return (hit.length > 0 ? hit : rows.filter(missing)).map((row) => row.key);
}

export function withoutStaleAnswers<
  T extends { interface: string | string[]; rules?: { answer?: string; type?: string }[] },
>(group: T): T {
  if (group.rules === undefined) return group;
  const keeps = takesAnswers(group);
  return {
    ...group,
    rules: group.rules.map((rule) => {
      if (rule.answer === undefined || (keeps && !ruleTakesPorts(rule.type ?? ""))) return rule;
      const { answer: _answer, ...rest } = rule;
      return rest;
    }),
  };
}

export function withoutStaleStrategies<
  T extends {
    interface: string | string[];
    rules?: { strategy?: object; strategyError?: string; type?: string }[];
  },
>(group: T): T {
  if (group.rules === undefined) return group;
  const keeps = answerMode(group) === "routed";
  return {
    ...group,
    rules: group.rules.map((rule) => {
      if (rule.strategy === undefined && rule.strategyError === undefined) return rule;
      const { strategy, strategyError: _error, ...rest } = rule;
      return strategy !== undefined && keeps && !ruleTakesPorts(rule.type ?? "")
        ? { ...rest, strategy }
        : rest;
    }),
  };
}

export function withoutStale<
  T extends {
    interface: string | string[];
    block?: unknown;
    resolve?: object;
    cloudflare?: boolean;
    lists?: { fetchVia?: string }[];
    rules?: { answer?: string; type?: string; strategy?: object; strategyError?: string }[];
  },
>(group: T): T {
  return withoutStaleStrategies(
    withoutStaleAnswers(withoutStaleRouting(withoutStaleFallback(withoutStaleBlock(group)))),
  );
}

export function toConfigPayload(groups: Group[]) {
  return { groups: structuredClone(groups).map(withoutStale) };
}
