import type { AnswerMode } from "../data/iface-choices";
import { deriveRule } from "./detect-rule-type";
import { parseV4, parseV6 } from "./device-validators";
import { isSinkAnswer, VALIDATOP_MAP } from "./rule-validators";

export type ImportReason = "name" | "type" | "hosts" | "unknown";

export function reasonLabel(reason: ImportReason, t: (s: string) => string): string {
  if (reason === "name") return t("not a domain name");
  if (reason === "type") return t("does not fit the chosen type");
  if (reason === "hosts") return t("needs an address, then names");
  return t("not a domain name, address or pattern");
}

export type ParsedLine = {
  text: string;
  rule: string;
  type: string | null;
  isValid: boolean;
  answer?: string;
  reason?: ImportReason;
};

const SKIPPED_NAMES = new Set([
  "localhost",
  "localhost.localdomain",
  "broadcasthost",
  "local",
  "ip6-localhost",
  "ip6-loopback",
  "ip6-localnet",
  "ip6-mcastprefix",
  "ip6-allnodes",
  "ip6-allrouters",
  "ip6-allhosts",
]);

export function hostsLine(line: string): { answer: string; names: string[] } | null {
  const [first = "", ...rest] = line.trim().split(/[ \t]+/);
  if (parseV4(first) === null && parseV6(first) === null) return null;
  const names = rest.join(" ").split("#")[0].split(" ").filter(Boolean);
  return names.length === 0 ? null : { answer: first, names };
}

function lineAnswer(answer: string, type: string, mode: AnswerMode): string | undefined {
  if (mode === "hosts") return answer;
  if (mode === "none" || type === "subnet" || type === "subnet6" || isSinkAnswer(answer)) {
    return undefined;
  }
  return answer;
}

export function parseImportLine(line: string, ruleType: string, mode: AnswerMode): ParsedLine[] {
  const trimmed = line.trim();
  if (!trimmed || trimmed.startsWith("#")) {
    return [{ text: line, rule: trimmed, type: null, isValid: false }];
  }

  const found = hostsLine(trimmed);
  if (found) {
    const type = ruleType === "auto" ? "domain" : ruleType;
    const validator = VALIDATOP_MAP[type];
    const answer = lineAnswer(found.answer, type, mode);
    return found.names
      .filter((name) => !SKIPPED_NAMES.has(name.toLowerCase()))
      .map((name) => {
        const isValid = Boolean(validator?.(name));
        return {
          text: name,
          rule: name,
          type: isValid ? type : "INVALID",
          isValid,
          ...(answer ? { answer } : {}),
          ...(isValid
            ? {}
            : {
                reason: ruleType === "auto" ? "name" : "type",
              }),
        };
      });
  }

  let type: string | null = null;
  let rule = trimmed;
  if (ruleType === "auto") {
    const derived = deriveRule(trimmed);
    if (derived) {
      type = derived.type;
      rule = derived.rule;
    }
  } else {
    const validator = VALIDATOP_MAP[ruleType];
    if (validator && validator(trimmed)) {
      type = ruleType;
    }
  }
  if (mode === "hosts") {
    return [
      {
        text: line,
        rule,
        type: "INVALID",
        isValid: false,
        reason: "hosts",
      },
    ];
  }
  if (type) return [{ text: line, rule, type, isValid: true }];
  return [
    {
      text: line,
      rule,
      type: "INVALID",
      isValid: false,
      reason: ruleType === "auto" ? "unknown" : "type",
    },
  ];
}
