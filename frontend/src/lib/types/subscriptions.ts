// === Subscriptions ===

export interface SubscriptionHeader {
	name: string;
	value: string;
}

// Пресет заголовков клиента: GET /api/singbox/subscriptions/header-profiles.
export interface SubscriptionHeaderProfile {
	kind: string;
	label: string;
	headersText: string;
}

// Ответ POST /api/singbox/subscriptions/detect-headers.
export interface DetectedSubscriptionProfile {
	kind: string;
	decryptedUrl?: string;
	// URL, которым следует заменить введённый: снятая обёртка / расшифрованная
	// ссылка. Нормализацию делает сервер, фронт её не повторяет.
	normalizedUrl?: string;
	isEncrypted?: boolean;
	headers: SubscriptionHeader[];
	headersText: string;
	label: string;
	serverCount: number;
}

export interface SubscriptionMember {
	tag: string;
	label?: string;
	protocol: string;
	server: string;
	port: number;
	sni?: string;
	transport?: string;
	security?: string;
}

export interface SubscriptionPreviewMember {
	key: string; // identity-суффикс (subID-независимый) для исключения при создании
	label?: string;
	protocol: string;
	server: string;
	port: number;
	sni?: string;
	transport?: string;
	security?: string;
}

export type SubscriptionMode = 'selector' | 'urltest' | 'fallback';

export interface SubscriptionURLTest {
	url: string;
	intervalSec: number;
	toleranceMs: number;
}

export const DEFAULT_SUBSCRIPTION_URLTEST: SubscriptionURLTest = {
	url: 'https://www.gstatic.com/generate_204',
	intervalSec: 60,
	toleranceMs: 50,
};

export interface SubscriptionInfoItem {
	id: string;
	label: string;
	tag?: string;
	source?: 'auto' | 'user' | string;
}

export interface SubscriptionRejectedMember {
	tag?: string;
	label?: string;
	protocol?: string;
	server?: string;
	port?: number;
	reason: string;
}

export interface Subscription {
	id: string;
	label: string;
	url: string;
	path: string; // пусто, если не файл
	isInline: boolean;
	isFile: boolean;
	headers: SubscriptionHeader[];
	refreshHours: number;
	lastFetched: string; // RFC 3339, "" when never fetched
	lastError?: string;
	selectorTag: string;
	inboundTag: string;
	listenPort: number;
	proxyIndex: number;
	memberTags: string[];
	members: SubscriptionMember[];
	orphanTags: string[];
	rejectedMembers?: SubscriptionRejectedMember[];
	infoItems?: SubscriptionInfoItem[];
	activeMember: string;
	enabled: boolean;
	mode: SubscriptionMode;
	urlTest?: SubscriptionURLTest;
	excludedTags?: string[];
	excludedMembers?: SubscriptionMember[];
	/** Regex (Go RE2) «включать только» — матчится по имени сервера. */
	filterInclude?: string;
	/** Regex (Go RE2) «исключать» — матчится по имени сервера. */
	filterExclude?: string;
	/** Display-зеркало серверов, скрытых фильтром (перестраивается при refresh). */
	filteredMembers?: SubscriptionMember[];
	/** Kernel iface для dial всех member-outbound'ов (#709). */
	bindInterface?: string;
	/** Каскадный исходящий outbound (detour). */
	detour?: string;
	/** Скачивать URL подписки через выбранный bindInterface / detour. */
	fetchViaEgress?: boolean;
	/** Реальный ID интерфейса цели каскада (nwg7, t2s8 и т.п.). */
	cascadeIface?: string;
	/** Флаг fail-closed деградации каскада ("block"). */
	cascadeDegraded?: boolean;
	cascadeDegradedReason?: string;
	/** X25519MLKEM768 всем Reality-серверам подписки. */
	realityMlkemOff?: boolean;
}

export interface SubscriptionRefreshResult {
	when: string;
	added: number;
	updated: number;
	orphaned: number;
	skippedVmess: number;
	skippedOther: number;
	skippedDuplicate: number;
	parseErrors?: string[];
}

export interface SubscriptionActiveNowResponse {
	now: string;
}

export interface CreateSubscriptionInput {
	label: string;
	url?: string;
	path?: string;
	inline?: string;
	headers: SubscriptionHeader[];
	refreshHours: number;
	enabled: boolean;
	mode?: SubscriptionMode;
	urlTest?: SubscriptionURLTest;
	excludedKeys?: string[];
	filterInclude?: string;
	filterExclude?: string;
	bindInterface?: string;
	detour?: string;
	fetchViaEgress?: boolean;
	realityMlkemOff?: boolean;
}

export interface UpdateSubscriptionInput {
	label?: string;
	url?: string;
	headers?: SubscriptionHeader[];
	refreshHours?: number;
	enabled?: boolean;
	mode?: SubscriptionMode;
	urlTest?: SubscriptionURLTest;
	filterInclude?: string;
	filterExclude?: string;
	bindInterface?: string;
	detour?: string;
	fetchViaEgress?: boolean;
	realityMlkemOff?: boolean;
}

// === Subscription aggregate groups (#372) ===

/** Сводная группа: один selector/urltest поверх членов нескольких подписок. */
export interface SubscriptionGroup {
	id: string;
	label: string;
	tag: string;
	inboundTag: string;
	listenPort: number;
	proxyIndex: number;
	mode: SubscriptionMode;
	urlTest?: SubscriptionURLTest;
	useSubscriptionIds: string[];
 directFirst?: boolean;
	filterInclude?: string;
	filterExclude?: string;
	bindInterface?: string;
	detour?: string;
	cascadeIface?: string;
	cascadeDegraded?: boolean;
	cascadeDegradedReason?: string;
	enabled: boolean;
	/** Серверное разрешение состава на момент запроса. */
	memberCount: number;
	members: SubscriptionGroupMemberPreview[];
}

export interface SubscriptionGroupMemberPreview {
	tag: string;
	label?: string;
}

export interface CreateSubscriptionGroupInput {
	label: string;
	/** Пользовательский outbound-тег (#572); пусто = авто "agg-<id8>". */
	tag?: string;
	mode?: SubscriptionMode; // default 'urltest'
	urlTest?: SubscriptionURLTest;
	useSubscriptionIds: string[];
 directFirst?: boolean;
	filterInclude?: string;
	filterExclude?: string;
	bindInterface?: string;
	detour?: string;
	enabled: boolean;
}

export interface UpdateSubscriptionGroupInput {
	label?: string;
	mode?: SubscriptionMode;
	urlTest?: SubscriptionURLTest;
	useSubscriptionIds?: string[];
 directFirst?: boolean;
	filterInclude?: string;
	filterExclude?: string;
	bindInterface?: string;
	detour?: string;
	enabled?: boolean;
}
