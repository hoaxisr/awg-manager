// Ключи событий модуля. Тест resources.test.ts сверяет их с resources/streams
// манифеста rust/crates/awgm-mod-freevpn/manifest.json в обе стороны.
export const FREEVPN_STATE = 'freevpn.state';
export const FREEVPN_RESOURCES = [FREEVPN_STATE, 'freevpn.scan', 'freevpn.find_junk', 'freevpn.get_warp'] as const;
export type FreevpnResource = (typeof FREEVPN_RESOURCES)[number];
