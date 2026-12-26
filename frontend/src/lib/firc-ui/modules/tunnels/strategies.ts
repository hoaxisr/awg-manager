import type {
  RuleStrategy,
  StrategyFound,
  StrategyNote,
  StrategyPart,
  StrategyProto,
  StrategyRow,
} from "../../types";
import { counted } from "../../utils/plural";
import { strategyLabel } from "./desync";

type T = (key: string) => string;

export type StrategyOption = {
  value: string;
  label: string;
  disabled?: boolean;
  hint?: string;
  subline?: string;
  missing?: boolean;
};

export const AUTO = "auto";

const RANK: Record<string, number> = { none: 0, golden: 1, silver: 2, user: 3, quic: 1 };

function offered(row: StrategyRow, proto: StrategyProto): boolean {
  if (row.kind === "none") return true;
  if (row.kind === "user") return (row.proto ?? "tcp") === proto;
  return (row.kind === "quic") === (proto === "quic");
}

const byName = (a: string, b: string) =>
  a.localeCompare(b, undefined, { numeric: true, sensitivity: "base" });

function byKindThenNumber(a: StrategyOption, b: StrategyOption): number {
  const ka = RANK[a.value.split(":")[0]] ?? 9;
  const kb = RANK[b.value.split(":")[0]] ?? 9;
  if (ka !== kb) return ka - kb;
  return byName(a.label, b.label);
}

export function strategyOptions(
  rows: readonly StrategyRow[],
  proto: StrategyProto,
  selected: string,
  t: T,
  locale: string,
): StrategyOption[] {
  const listed = rows
    .filter((row) => offered(row, proto))
    .map((row) => ({
      value: row.id || `file:${row.name}`,
      label: row.id ? strategyLabel(row.id, t) : row.name,
      subline: describe(row.parts, t, locale) || undefined,
      ...(isRefused(row) ? { disabled: true, hint: rowReason(row, t) } : {}),
    }))
    .sort(byKindThenNumber);
  const options: StrategyOption[] = [{ value: AUTO, label: t("Auto") }, ...listed];
  if (selected !== AUTO && !options.some((o) => o.value === selected)) {
    options.push({ value: selected, label: strategyLabel(selected, t), missing: true });
  }
  return options;
}

function matches(option: StrategyOption, word: string): boolean {
  const number = /^[№#]?(\d+)$/.exec(word)?.[1];
  if (number) return new RegExp(`(^|\\D)${number}`).test(option.label);
  return `${option.label} ${option.subline ?? ""}`.toLowerCase().includes(word);
}

export function searchOptions(options: readonly StrategyOption[], query: string): StrategyOption[] {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  return options.filter(
    (o) => o.value === AUTO || o.value === "none" || words.every((word) => matches(o, word)),
  );
}

export function pinWith(
  pin: RuleStrategy | undefined,
  proto: StrategyProto,
  value: string,
): RuleStrategy | undefined {
  const next: RuleStrategy = { ...pin };
  if (value === AUTO) delete next[proto];
  else next[proto] = value;
  return next.tcp === undefined && next.quic === undefined ? undefined : next;
}

export function pinText(pin: RuleStrategy | undefined, t: T): string {
  const parts = (["tcp", "quic"] as const)
    .filter((proto) => pin?.[proto])
    .map((proto) => `${proto.toUpperCase()}: ${strategyLabel(pin![proto]!, t)}`);
  return parts.length ? parts.join(" · ") : t("Strategy: auto");
}

export type StrategyGroups = {
  sites: StrategyRow[];
  quic: StrategyRow[];
  own: StrategyRow[];
};

const numberOf = (row: StrategyRow) => Number(row.id.split(":")[1]);

export function strategyGroups(rows: readonly StrategyRow[]): StrategyGroups {
  const of = (kind: StrategyRow["kind"]) => rows.filter((row) => row.kind === kind);
  const numbered = (kind: StrategyRow["kind"]) =>
    of(kind).sort((a, b) => numberOf(a) - numberOf(b));
  return {
    sites: [...numbered("golden"), ...numbered("silver")],
    quic: numbered("quic"),
    own: of("user").sort((a, b) => byName(a.name, b.name)),
  };
}

export function withKeys<T>(items: readonly T[], keyOf: (item: T) => string) {
  const seen = new Map<string, number>();
  return items.map((item) => {
    const base = keyOf(item);
    const n = (seen.get(base) ?? 0) + 1;
    seen.set(base, n);
    return { key: n > 1 ? `${base}/${n}` : base, item };
  });
}

function cutPlace(marker: string, t: T): string {
  if (/^\d+$/.test(marker)) {
    return Number(marker) <= 8
      ? t("at the start")
      : t("after byte {n}").replace("{n}", () => marker);
  }
  if (/^-\d+$/.test(marker)) return t("near the end");
  if (/^(host|sni)([+-]0|-\d+)?$/.test(marker)) return t("before the site name");
  if (/^endhost(-0|\+\d+)?$/.test(marker)) return t("after the site name");
  if (/^(host|sni|endhost|sld|midsld|endsld)([+-]\d+)?$/.test(marker)) return t("in the site name");
  if (/^sniext([+-]\d+)?$/.test(marker)) return t("before the site name");
  return marker;
}

function cutPlaces(list: string, t: T): string {
  if (list === "sni+1") return t("after the first letter of the site name");
  if (list === "sni+1,endhost-1") {
    return t("after the first letter of the site name and before the last one");
  }
  const places = [...new Set((list || "2").split(",").map((m) => cutPlace(m.trim(), t)))];
  const last = places.pop() ?? "";
  if (places.length === 0) return last;
  return t("{places} and {last}")
    .replace("{places}", () => places.join(", "))
    .replace("{last}", () => last);
}

function noiseText(arg: string, t: T, locale: string): string {
  const [each, first] = arg.split(",").map(Number);
  if (first === 1) {
    return counted(
      each,
      locale,
      t("a junk packet before the first one"),
      t("{n} junk packets before the first one (2-4)"),
      t("{n} junk packets before the first one"),
    );
  }
  return counted(
    each,
    locale,
    t("a junk packet before each of the first {first}"),
    t("{n} junk packets before each of the first {first} (2-4)"),
    t("{n} junk packets before each of the first {first}"),
  ).replace("{first}", String(first));
}

function partText({ kind, arg }: StrategyPart, t: T, locale: string): string {
  const cut = (text: string) => text.replace("{where}", () => cutPlaces(arg, t));
  switch (kind) {
    case "fake":
      return arg ? t("fake hello of {site}").replace("{site}", () => arg) : t("fake hello");
    case "split":
      return cut(t("cut {where}"));
    case "disorder":
      return cut(t("cut {where}, in reverse order"));
    case "hostfake":
      return arg
        ? t("fake name {site} inside the request").replace("{site}", () => arg)
        : t("fake site name inside the request");
    case "fakedsplit":
      return cut(t("cut {where}, fakes between the pieces"));
    case "fakeddisorder":
      return cut(t("cut {where}, fakes between the pieces, in reverse order"));
    case "overlap":
      return t("with an overlap");
    case "noise":
      return noiseText(arg, t, locale);
    case "reaches":
      return t("the junk reaches the site");
    case "times": {
      const many = t("{n} times");
      return counted(Number(arg), locale, many, t("{n} times (2-4)"), many);
    }
    case "pad": {
      const bytes = Number(arg);
      const many =
        bytes < 0 ? t("the packet is {n} bytes shorter") : t("the packet is {n} bytes longer");
      const few =
        bytes < 0
          ? t("the packet is {n} bytes shorter (2-4)")
          : t("the packet is {n} bytes longer (2-4)");
      return counted(Math.abs(bytes), locale, many, few, many);
    }
    case "frag":
      return t("in two IP fragments, cut after byte {n}").replace("{n}", () => arg);
    case "fragback":
      return t("in two IP fragments, cut after byte {n}, the second one first").replace(
        "{n}",
        () => arg,
      );
    case "reverse":
      return t("the pieces in reverse order");
    case "hostlast":
      return t("the piece with the site name goes last");
    case "syndata":
      return t("data in the first packet of the connection");
    case "syncopy":
      return t("a decoy copy of the first packet of the connection");
    case "ackhide":
      return t("the packet that confirms the connection is hidden");
    case "window":
      return t("the site answers in small pieces");
    case "urgent":
      return t("an extra urgent byte in the hello");
    case "raw":
      return arg;
    default:
      return arg ? `${kind} ${arg}` : kind;
  }
}

export function describe(parts: readonly StrategyPart[] | undefined, t: T, locale: string): string {
  return (parts ?? []).map((part) => partText(part, t, locale)).join(", ");
}

export function describeId(id: string, rows: readonly StrategyRow[], t: T, locale: string): string {
  return describe(rows.find((row) => row.id === id)?.parts, t, locale);
}

export function noteText({ code, arg = "" }: StrategyNote, t: T): string {
  const about = (text: string) => text.replace("{arg}", () => arg);
  switch (code) {
    case "every_name":
      return about(
        t("The list of sites or addresses ({arg}) is not used, the strategy is for every site"),
      );
    case "any_port":
      return about(t("The port limit ({arg}) is not used, the strategy works on any port"));
    case "auto":
      return about(t("firc tries the strategies in turn itself, {arg} is not needed for that"));
    case "split_numbers":
      return about(
        t(
          "The text holds several variants, each strategy= number is taken as a strategy of its own",
        ),
      );
    case "other_packets":
      return about(
        t(
          "{arg} is left out: it is for other data, and firc changes only the first request to a site",
        ),
      );
    case "never_runs":
      return about(
        t("{arg} never runs: the variants are tried by their strategy= number, and it has none"),
      );
    case "first_only":
      return about(
        t("The range --out-range={arg} is not used, firc changes only the first request to a site"),
      );
    case "skip_payload":
      return about(
        t(
          "Everything for data of the kind {arg} is left out: firc changes only the first request to a site",
        ),
      );
    case "skip_range":
      return about(
        t(
          "Everything for the range --out-range={arg} is left out: the first request to a site is not in it",
        ),
      );
    case "skip_blob":
      return about(t("There is no file {arg}: everything optional that needs it is left out"));
    case "zero_blob":
      return about(t("There is no file {arg}, zeros are sent in its place"));
    case "init_ignored":
      return about(t("The script {arg} is not run, firc has functions of its own"));
    case "one_marker":
      return about(t("Of the places listed in {arg} only the first one counts"));
    case "no_effect":
      return about(t("{arg} changes nothing here"));
    case "ignored":
      return about(t("{arg} is not used"));
    case "rest_ignored":
      return about(t("Everything after -- is not used"));
    case "section_skipped":
      return about(t("Part {arg} of the text is left out, nfqws2 does not run it either"));
    case "syn":
      return about(t("Some large sites drop the connection with this strategy"));
    case "badsum":
      return about(t("Some large sites take the fake data for real and may not open"));
    case "ttl":
      return about(
        t("Only for sites at a distance of over {arg} network hops, nearer ones may not open"),
      );
    case "full_ttl":
      return about(t("{arg} is not used for QUIC: the distance to the site is not known there"));
    case "more":
      return t("and {n} more").replace("{n}", () => arg);
    default:
      return arg ? `${code}: ${arg}` : code;
  }
}

export const missingFileNote = (notes: readonly StrategyNote[] | undefined) =>
  notes?.find(({ code }) => code === "skip_blob" || code === "zero_blob");

export function fileToUpload(c: StrategyFound): string {
  if (c.state === "file") return c.arg ?? "";
  const missing = c.state === "refused" ? undefined : missingFileNote(c.notes);
  return missing?.arg ?? c.file?.name ?? "";
}

export function reasonText(
  code: string | undefined,
  arg: string | undefined,
  error: string | undefined,
  t: T,
): string {
  const about = (bare: string, named: string) => (arg ? named.replace("{arg}", () => arg) : bare);
  const why = (text: string) => text.replace("{error}", () => error ?? "");
  switch (code) {
    case "incoming":
      return t("Changes incoming packets. firc cannot do that");
    case "handshake":
      return about(
        t("Changes how the connection is opened in a way firc cannot do"),
        t("Changes how the connection is opened in a way firc cannot do ({arg})"),
      );
    case "function":
      return about(
        t("Uses a function firc does not support"),
        t("firc does not support the function {arg}"),
      );
    case "argument":
      return about(t("A parameter does not fit"), t("The parameter {arg} does not fit"));
    case "file":
      return about(t("Needs a file"), t("Needs the file {arg}"));
    case "nfqws1":
      return t("This is an nfqws1 strategy. It must be for nfqws2, with --lua-desync");
    case "breaks":
      return about(
        t("Connections would stop opening"),
        t("Connections would stop opening ({arg})"),
      );
    case "no_tls":
      return t("There is no strategy for HTTPS sites here");
    case "no_quic":
      return about(t("There is no strategy for QUIC here"), t("{arg} does nothing for QUIC"));
    case "no_uplink":
      return about(
        t("The route of the desync tunnel is not ready on the router yet. Try again in a moment"),
        t(
          "The route of the desync tunnel {arg} is not ready on the router yet. Try again in a moment",
        ),
      );
    case "no_doh":
      return t("DNS over HTTPS is not running on the router, no site can be checked without it");
    case "http":
      return t("Only for sites without encryption (port 80). firc cannot do that");
    case "gap":
      return about(t("The strategy= numbers have a gap"), t("The strategy= numbers skip {arg}"));
    case "number":
      return about(t("A strategy= number does not fit"), t("The number {arg} does not fit"));
    case "stages":
      return about(
        t("Too many actions in one strategy"),
        t("Too many actions in one strategy, at most {arg} are possible"),
      );
    case "hex_long":
      return t("The 0x… string is too long, upload it as a file");
    case "value":
      return about(t("A value does not fit"), t("The value {arg} does not fit"));
    case "text_long":
      return about(
        t("Too much text or too many strategies at once"),
        t("Too much text or too many strategies at once, the limit is {arg}"),
      );
    case "several":
      return about(
        t("The file holds several strategies. Delete it and paste the text through “Add”"),
        t("The file holds several strategies ({arg}). Delete it and paste the text through “Add”"),
      );
    case "other":
      return why(t("firc cannot run this: {error}"));
    case "name":
      return t(
        "The name does not fit: a-z, 0-9, - and _, at most 32 characters, a letter or a digit first",
      );
    case "taken":
      return about(t("This name is taken"), t("The name {arg} is taken"));
    case "same":
      return arg
        ? t("The same strategy is already here: {name}").replace("{name}", () =>
            strategyLabel(arg, t),
          )
        : t("The same strategy is already here");
    case "room":
      return about(
        t("At most 32 own strategies can be kept"),
        t("At most 32 own strategies can be kept, too many by {arg}"),
      );
    case "quic_room":
      return about(
        t("At most 8 own strategies can be for QUIC"),
        t("At most 8 own strategies can be for QUIC, too many by {arg}"),
      );
    case "used":
      return about(
        t("Saved strategies need this file"),
        t("First delete the strategies that need the file: {arg}"),
      );
    case "shipped":
      return about(
        t("This file comes with firc and cannot be replaced"),
        t("The file {arg} comes with firc and cannot be replaced"),
      );
    case "size":
      return t("A file must be from 1 to 8192 bytes");
    case "files_full":
      return t("At most 32 files can be kept");
    case "io":
      return why(t("The router could not read or write this: {error}"));
    case "running":
      return t("Another check is running");
    default:
      return error ?? "";
  }
}

export const isRefused = (row: StrategyRow) => Boolean(row.error || row.code || !row.id);

function oneReason(
  code: string | undefined,
  arg: string | undefined,
  error: string | undefined,
  t: T,
): string {
  if (code !== "text_long") return reasonText(code, arg, error, t);
  return arg
    ? t("The text of the strategy is too long, at most {arg} bytes are possible").replace(
        "{arg}",
        () => arg,
      )
    : t("The text of the strategy is too long");
}

const rowReason = (row: StrategyRow, t: T) => oneReason(row.code, row.arg, row.error, t);

export type StrategyStatus = { tone: "good" | "bad" | "idle" | "warn"; text: string };

const SHOWN_NAMES = 3;

function opensText(won: number, names: readonly string[], t: T): string {
  const shown = names.slice(0, SHOWN_NAMES);
  if (shown.length === 0) return t("Sites it opens: {n}").replace("{n}", String(won));
  const rest = won - shown.length;
  return (rest > 0 ? t("Opens: {names} and {n} more") : t("Opens: {names}"))
    .replace("{names}", () => shown.join(", "))
    .replace("{n}", String(rest));
}

export function allSites(row: StrategyRow, t: T): string {
  const { won = 0, names = [] } = row.stats ?? {};
  const rest = won - names.length;
  if (names.length === 0 || (rest <= 0 && names.length <= SHOWN_NAMES)) return "";
  return (rest > 0 ? t("Latest sites: {names} and {n} more") : t("All the sites: {names}"))
    .replace("{names}", () => names.join(", "))
    .replace("{n}", String(rest));
}

function pinnedText(groups: readonly string[], t: T): string {
  const named = groups.map((name) => t("“{name}”").replace("{name}", () => name || t("untitled")));
  return (
    named.length === 1 ? t("Pinned in the group {names}") : t("Pinned in the groups {names}")
  ).replace("{names}", () => named.join(", "));
}

export function statusOf(row: StrategyRow, running: boolean, t: T, locale: string): StrategyStatus {
  const { tried, won, names } = row.stats ?? { tried: 0, won: 0, names: [] };
  const pinned = row.groups?.length ? pinnedText(row.groups, t) : "";
  const line = (tone: StrategyStatus["tone"], text: string): StrategyStatus => ({
    tone,
    text: pinned ? `${text}. ${pinned}` : text,
  });
  if (isRefused(row)) return line("warn", rowReason(row, t));
  if (!running) return line("idle", t("Results show while the tunnel is on"));
  if (won > 0) return line("good", opensText(won, names, t));
  if (tried === 1) return line("bad", t("Tried on 1 site, it did not open"));
  if (tried > 0) {
    const many = t("Tried on {n} sites, none opened");
    return line("bad", counted(tried, locale, t("Tried on {n} site, none opened"), many, many));
  }
  if (pinned) {
    return {
      tone: "idle",
      text: t("{pinned}, results of pinned ones do not count").replace("{pinned}", () => pinned),
    };
  }
  return line("idle", t("Not tried in the last 24 hours"));
}

type Refusal = { error: string; code?: string; arg?: string; name?: string };

function refusalOf(message: string): Refusal {
  try {
    const body = JSON.parse(message) as Refusal;
    if (typeof body.error === "string" && body.error) return body;
  } catch {}
  return { error: message };
}

export function refusalReason(message: string, t: T): string {
  const { error, code, arg, name } = refusalOf(message);
  if (code === "used") {
    return arg
      ? t("The strategy is pinned, first remove it from the rules of: {groups}").replace(
          "{groups}",
          () => arg,
        )
      : t("The strategy is pinned, first remove it from the rules of the groups");
  }
  if (code === "taken") return reasonText(code, arg || name, error, t);
  return name ? oneReason(code, arg, error, t) : reasonText(code, arg, error, t);
}

export function fileReason(message: string, t: T): string {
  const { error, code, arg } = refusalOf(message);
  if (code === "name") {
    return t("The file name does not fit: letters, digits, . _ and -, at most 64 characters");
  }
  return reasonText(code, arg, error, t);
}

export function shortDate(at: number, locale: string): string {
  return new Date(at * 1000).toLocaleDateString(locale, {
    dateStyle: locale === "ru" ? "short" : "medium",
  });
}
