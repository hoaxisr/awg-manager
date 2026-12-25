type T = (key: string) => string;

const DNS_REASONS: [RegExp, (t: T) => string][] = [
  [/^the route's DNS did not resolve (.+)$/, (t) => t("the route's DNS did not resolve {host}")],
  [/^the group's DNS did not resolve (.+)$/, (t) => t("the group's DNS did not resolve {host}")],
  [
    /^the connection left the addresses the route's DNS gave$/,
    (t) => t("the connection left the addresses the route's DNS gave"),
  ],
  [
    /^the connection left the addresses the group's DNS gave$/,
    (t) => t("the connection left the addresses the group's DNS gave"),
  ],
];

export function dnsReason(error: string, t: T): string | undefined {
  for (const [pattern, text] of DNS_REASONS) {
    const m = pattern.exec(error);
    if (m) return text(t).replace("{host}", () => m[1] ?? "");
  }
  return undefined;
}
