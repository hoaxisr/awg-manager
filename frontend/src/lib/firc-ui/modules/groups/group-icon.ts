import { QURE_BASE, QURE_ICONS } from "./qure-icons";

export function qureUrl(name: string): string {
  return QURE_BASE + encodeURIComponent(name) + ".png";
}

export function findIcons(query: string, icons: readonly string[] = QURE_ICONS): readonly string[] {
  const q = query.trim().toLowerCase().replace(/\s+/g, "_");
  return q ? icons.filter((name) => name.toLowerCase().includes(q)) : icons;
}
