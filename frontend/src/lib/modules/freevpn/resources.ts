// Ключи событий модуля freevpn (WARP-only): совпадают с manifest.json (resources + streams).
export const FREEVPN_STATE_RESOURCE = 'freevpn.state' as const;
export const FREEVPN_RESOURCES = [FREEVPN_STATE_RESOURCE] as const;
export type FreevpnResource = (typeof FREEVPN_RESOURCES)[number];
