// ─────────────────────────────────────────────
// #region Routing — tunnels
// ─────────────────────────────────────────────

export interface RoutingTunnel {
	id: string;
	name: string;
	iface?: string; // kernel interface name ("nwg0", "opkgtun10", "ppp0"); у system-записей — NDMS-id (см. hrTargetTunnel)
	type: 'managed' | 'system' | 'wan';
	status: string;
	available: boolean;
	/** Предупреждение каталога, напр. «нет адреса в NDMS» (issue #935). */
	warning?: string;
	/** Системный WireGuard-сервер (managed, помеченный или встроенный), F503. */
	server?: boolean;
}

// #endregion

// ─────────────────────────────────────────────
// #region Access Policies — ip policy
// ─────────────────────────────────────────────

export interface AccessPolicy {
	name: string;
	description: string;
	standalone: boolean;
	interfaces: AccessPolicyInterface[];
	deviceCount: number;
	/** true for Policy0..PolicyN; false for HydraRoute Neo and other custom NDMS profiles */
	isStandard?: boolean;
	/** Интерфейсы, снятые мониторингом до восстановления связи (F752). */
	held?: string[];
}

export interface AccessPolicyInterface {
	name: string;
	label?: string;
	order: number;
	denied?: boolean;
}

export interface PolicyDevice {
	mac: string;
	ip: string;
	name: string;
	hostname: string;
	active: boolean;
	link: string;
	policy: string;
}

export interface PolicyGlobalInterface {
	name: string;
	label: string;
	up: boolean;
}

// #endregion

// ─────────────────────────────────────────────
// #region Client Routes — per-device VPN routing
// ─────────────────────────────────────────────

export interface ClientRoute {
	id: string;
	clientIp: string;
	clientHostname: string;
	tunnelId: string;
	fallback: 'drop' | 'bypass';
	enabled: boolean;
}

// #endregion
