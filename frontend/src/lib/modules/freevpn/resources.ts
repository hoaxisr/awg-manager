// Ключ инвалидации, по которому страница перечитывает состояние модуля (BEHAVIOR.md, resources).
export const FREEVPN_STATUS_RESOURCE = 'freevpn.state' as const;
export const FREEVPN_RESOURCES = [
	FREEVPN_STATUS_RESOURCE,
	'freevpn.watch',
	'freevpn.scan',
	'freevpn.find_junk',
	'freevpn.swap',
] as const;
export type FreevpnResource = (typeof FREEVPN_RESOURCES)[number];
