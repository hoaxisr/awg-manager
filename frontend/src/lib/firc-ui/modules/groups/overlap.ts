import type { DeviceSelector, Rule } from "../../types";
import { parseV4, parseV6 } from "../../utils/device-validators";

export type OverlapKind = "shadowed" | "split";

export type RuleOverlap = {
  kind: OverlapKind;
  groupId: string;
  groupName: string;
  ruleId: string;
};

export type OverlapGroup = {
  id: string;
  name: string;
  enable: boolean;
  devices: DeviceSelector;
  rules: Rule[];
};

export function ruleKey(rule: Pick<Rule, "type" | "rule" | "proto" | "ports">): string {
  return `${rule.type}:${rule.rule}:${rule.proto ?? ""}:${rule.ports ?? ""}`;
}

function answerKey(answer: string | undefined): string {
  if (!answer) return "";
  const v4 = parseV4(answer);
  if (v4 !== null) return `4:${v4.join(".")}`;
  const v6 = parseV6(answer);
  if (v6 !== null) return `6:${v6.join(":")}`;
  return answer.replace(/\.$/, "").toLowerCase();
}

const entries = (list: string[]) => new Set(list.map((e) => e.trim()).filter(Boolean));

export function admitsEveryDeviceOf(upper: DeviceSelector, lower: DeviceSelector): boolean {
  const upperAllow = entries(upper.allow);
  const upperDeny = entries(upper.deny);
  if (upperAllow.size === 0 && upperDeny.size === 0) return true;
  const lowerAllow = entries(lower.allow);
  const lowerDeny = entries(lower.deny);
  if (upperAllow.size !== lowerAllow.size) return false;
  for (const e of upperAllow) if (!lowerAllow.has(e)) return false;
  for (const e of upperDeny) if (!lowerDeny.has(e)) return false;
  return true;
}

export function computeOverlaps(groups: OverlapGroup[]): Map<string, RuleOverlap> {
  const earlier = new Map<string, { group: OverlapGroup; rule: Rule }[]>();
  const overlaps = new Map<string, RuleOverlap>();
  for (const group of groups) {
    for (const rule of group.rules) {
      if (!rule.rule.trim()) continue;
      const key = ruleKey(rule);
      let before = earlier.get(key);
      if (!before) {
        before = [];
        earlier.set(key, before);
      }
      const rivals = before.filter(
        (e) => e.group !== group || answerKey(e.rule.answer) === answerKey(rule.answer),
      );
      if (rivals.length > 0) {
        const shadow = rivals.find((e) => admitsEveryDeviceOf(e.group.devices, group.devices));
        const named = shadow ?? rivals[0];
        overlaps.set(rule.id, {
          kind: shadow ? "shadowed" : "split",
          groupId: named.group.id,
          groupName: named.group.name,
          ruleId: named.rule.id,
        });
      }
      if (group.enable && rule.enable) before.push({ group, rule });
    }
  }
  return overlaps;
}
