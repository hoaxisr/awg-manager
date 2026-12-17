import { m } from '$lib/i18n';
import { formatHostPort } from '$lib/utils/endpoint';
import { formatRelativeTime } from '$lib/utils/format';
import { singboxDelayState, type SingboxDelayState } from '$lib/utils/singboxDelay';
import { isAutoSelectMode, subscriptionModeLabel } from '$lib/utils/subscriptionMode';
import { subscriptionName } from '$lib/utils/subscriptionMember';
import { protocolLabel } from '$lib/components/tunnels/sections/singboxRows';
import type { Subscription, SubscriptionGroup } from '$lib/types';
import type { RowTone, TunnelRowView } from '$lib/components/tunnels/table/types';

export interface ServerView {
	tag: string;
	name: string;
	protocol: string;
	/** host:port */
	address: string;
	delayMs: number | null;
	delayTone: RowTone;
	active: boolean;
}

const DELAY_TONE: Record<SingboxDelayState, RowTone> = {
	ok: 'success',
	slow: 'warning',
	fail: 'danger',
	unknown: 'muted',
	stopped: 'muted',
};

function delayTone(ms: number | null): RowTone {
	if (ms === null) return 'muted';
	if (ms <= 0) return 'danger';
	return DELAY_TONE[singboxDelayState({ latest: ms })];
}

/** Замеры по возрастанию, затем тайм-ауты (<= 0), затем «нет данных». */
function delayRank(ms: number | null): number {
	if (ms === null) return 2;
	return ms > 0 ? 0 : 1;
}

function memberName(label: string | undefined, tag: string): string {
	return label?.trim() || tag;
}

function norm(q: string): string {
	return q.trim().toLowerCase();
}

/** Совпадение запроса с подпиской: по имени и по каждому серверу (label, tag, server). */
export function subscriptionMatches(sub: Subscription, q: string): { name: boolean; tags: Set<string> } {
	const needle = norm(q);
	if (!needle) return { name: true, tags: new Set(sub.members.map((x) => x.tag)) };
	const has = (s: string | undefined) => (s ?? '').toLowerCase().includes(needle);
	return {
		name: has(subscriptionName(sub)),
		tags: new Set(
			sub.members.filter((x) => has(x.label) || has(x.tag) || has(x.server)).map((x) => x.tag),
		),
	};
}

/** Подписки, прошедшие поиск (пустой запрос — все), с разбором совпадения. */
export function matchingSubscriptions(
	subs: Subscription[],
	q: string,
): { sub: Subscription; found: ReturnType<typeof subscriptionMatches> }[] {
	return subs
		.map((sub) => ({ sub, found: subscriptionMatches(sub, q) }))
		.filter((x) => x.found.name || x.found.tags.size > 0);
}

/** Группы, прошедшие поиск по подписи или тегу (пустой запрос — все). */
export function matchingGroups(groups: SubscriptionGroup[], q: string): SubscriptionGroup[] {
	const needle = norm(q);
	if (!needle) return groups;
	return groups.filter((g) => g.label.toLowerCase().includes(needle) || g.tag.toLowerCase().includes(needle));
}

/** Серверы подписки для раскрытия: по задержке (без замера — в конец); активный — флагом. */
export function serverViews(
	sub: Subscription,
	opts: {
		activeTag: string | null;
		delays: (tag: string) => number | null;
		only?: Set<string>;
		excludedProtocols?: Set<string>;
		query?: string;
	},
): ServerView[] {
	const matched = opts.query && norm(opts.query) ? subscriptionMatches(sub, opts.query).tags : null;
	return sub.members
		.filter(
			(x) =>
				(!opts.only || opts.only.has(x.tag)) &&
				!opts.excludedProtocols?.has(x.protocol) &&
				(!matched || matched.has(x.tag)),
		)
		.map((x): ServerView => {
			const delayMs = opts.delays(x.tag);
			return {
				tag: x.tag,
				name: memberName(x.label, x.tag),
				protocol: protocolLabel(x.protocol),
				address: formatHostPort(x.server, x.port),
				delayMs,
				delayTone: delayTone(delayMs),
				active: x.tag === opts.activeTag,
			};
		})
		.sort((a, b) => delayRank(a.delayMs) - delayRank(b.delayMs) || (a.delayMs ?? 0) - (b.delayMs ?? 0));
}

/** Ручной выбор сервера доступен только в режиме selector. */
export function canPickActive(sub: Subscription): boolean {
	return !isAutoSelectMode(sub.mode);
}

function activeState(sub: Subscription, activeName: string | null, delayMs: number | null): TunnelRowView['state'] {
	if (!sub.enabled) return { label: m.subscriptions_card_feed_off(), tone: 'muted' };
	let label = '—';
	if (activeName) {
		label = delayMs === null
			? activeName
			: `${activeName} · ${delayMs > 0 ? m.tunnels_state_delay_ms({ ms: delayMs }) : m.tunnels_state_delay_timeout()}`;
	}
	if (isAutoSelectMode(sub.mode)) label += ` · ${m.subscriptions_row_auto()}`;
	return { label, tone: delayTone(delayMs) };
}

export function subscriptionRowView(
	sub: Subscription,
	ctx: {
		activeName: string | null;
		activeDelayMs: number | null;
		traffic: string | undefined;
		expanded: boolean;
		busy: boolean;
		onopen: () => void;
		ontoggle: () => void;
		onexpand: () => void;
	},
): TunnelRowView {
	const isGroup = sub.isInline || (!sub.isFile && !sub.url?.trim());
	const updated = sub.lastFetched ? formatRelativeTime(new Date(sub.lastFetched)) : '—';
	return {
		key: sub.id,
		name: subscriptionName(sub),
		onopen: ctx.onopen,
		toggle: { checked: sub.enabled, busy: ctx.busy, onchange: ctx.ontoggle },
		type: isGroup ? m.subscriptions_row_type_group() : m.subscriptions_row_type_subscription(),
		typeSub:
			sub.refreshHours > 0
				? m.subscriptions_row_refresh_every({ hours: sub.refreshHours })
				: m.subscriptions_row_refresh_off(),
		state: activeState(sub, ctx.activeName, ctx.activeDelayMs),
		traffic: ctx.traffic,
		cells: {
			servers: String(sub.memberTags.length),
			updated: sub.lastError ? { text: updated, tone: 'danger', title: sub.lastError } : updated,
		},
		expand: { open: ctx.expanded, ontoggle: ctx.onexpand },
	};
}

export function serverGroupRowView(
	g: SubscriptionGroup,
	subs: Subscription[],
	ctx: { busy: boolean; onopen: () => void; ontoggle: () => void },
): TunnelRowView {
	const used = new Set(g.useSubscriptionIds);
	return {
		key: `group:${g.id}`,
		name: g.label || g.tag,
		onopen: ctx.onopen,
		toggle: { checked: g.enabled, busy: ctx.busy, onchange: ctx.ontoggle },
		type: m.subscriptions_row_type_group(),
		// Колонки состояния у таблицы групп нет; поле нужно только типу строки.
		state: { label: '', tone: 'muted' },
		cells: {
			mode: subscriptionModeLabel(g.mode),
			servers: String(g.memberCount),
			from: subs.filter((s) => used.has(s.id)).map(subscriptionName).join(', '),
			port: g.listenPort ? String(g.listenPort) : '—',
		},
	};
}
