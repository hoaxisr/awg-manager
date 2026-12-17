import { describe, it, expect } from 'vitest';
import type { Subscription, SubscriptionGroup, SubscriptionMember } from '$lib/types';
import {
	canPickActive,
	matchingGroups,
	matchingSubscriptions,
	serverGroupRowView,
	serverViews,
	subscriptionMatches,
	subscriptionRowView,
} from './subscriptionRows';

function member(tag: string, protocol = 'vless', label = tag): SubscriptionMember {
	return { tag, label, protocol, server: `${tag}.example.com`, port: 443 };
}

function sub(over: Partial<Subscription> = {}): Subscription {
	const members = [member('a'), member('b', 'trojan'), member('c')];
	return {
		id: 's1',
		label: 'Alpha',
		url: 'https://x.test/sub',
		path: '',
		isInline: false,
		isFile: false,
		headers: [],
		refreshHours: 6,
		lastFetched: '',
		selectorTag: 'sel',
		inboundTag: 'in',
		listenPort: 7890,
		proxyIndex: 0,
		memberTags: members.map((x) => x.tag),
		members,
		orphanTags: [],
		activeMember: 'a',
		enabled: true,
		mode: 'selector',
		...over,
	};
}

const ctx = {
	activeName: 'a',
	activeDelayMs: 87,
	traffic: undefined,
	expanded: false,
	busy: false,
	onopen: () => {},
	ontoggle: () => {},
	onexpand: () => {},
};

describe('subscriptionMatches', () => {
	it('совпадение по имени сервера не затрагивает имя подписки', () => {
		const r = subscriptionMatches(sub({ members: [member('x1', 'vless', 'Berlin')] }), ' berlin ');
		expect(r.name).toBe(false);
		expect([...r.tags]).toEqual(['x1']);
	});
	it('пустой запрос — всё', () => {
		const r = subscriptionMatches(sub(), '  ');
		expect(r.name).toBe(true);
		expect(r.tags.size).toBe(3);
	});
});

describe('serverViews', () => {
	const delays: Record<string, number | null> = { a: 300, b: null, c: 87, z: 0 };
	const d = (t: string) => delays[t];
	it('сортирует по задержке, null в конец, активный не двигается', () => {
		const v = serverViews(sub(), { activeTag: 'a', delays: d });
		expect(v.map((x) => x.tag)).toEqual(['c', 'a', 'b']);
		expect(v.find((x) => x.active)?.tag).toBe('a');
		expect(v[0].address).toBe('c.example.com:443');
	});
	it('тайм-аут (0) после замеров, перед null; тон danger', () => {
		const subz = sub({ members: [member('a'), member('b'), member('c'), member('z')] });
		const v = serverViews(subz, { activeTag: null, delays: d });
		expect(v.map((x) => x.tag)).toEqual(['c', 'a', 'z', 'b']);
		expect(v[2].delayTone).toBe('danger');
	});
	it('only и query сужают список', () => {
		expect(serverViews(sub(), { activeTag: null, delays: d, only: new Set(['a']) }).map((x) => x.tag)).toEqual(['a']);
		expect(serverViews(sub(), { activeTag: null, delays: d, query: 'C.EXAMPLE' }).map((x) => x.tag)).toEqual(['c']);
	});
	it('фильтр протокола убирает trojan', () => {
		const v = serverViews(sub(), { activeTag: null, delays: d, excludedProtocols: new Set(['trojan']) });
		expect(v.map((x) => x.tag)).not.toContain('b');
	});
});

describe('subscriptionRowView', () => {
	it('urltest дописывает «авто»', () => {
		expect(subscriptionRowView(sub({ mode: 'urltest' }), ctx).state.label).toContain('авто');
		expect(subscriptionRowView(sub(), ctx).state.label).not.toContain('авто');
	});
	it('выключенная — «Выключена» серым, без активного и задержки', () => {
		expect(subscriptionRowView(sub({ enabled: false }), ctx).state).toEqual({ label: 'Выключена', tone: 'muted' });
	});
	it('авторежим без активного — «— · авто»', () => {
		const r = subscriptionRowView(sub({ mode: 'urltest' }), { ...ctx, activeName: null, activeDelayMs: null });
		expect(r.state.label).toBe('— · авто');
		expect(subscriptionRowView(sub(), { ...ctx, activeName: null, activeDelayMs: null }).state.label).toBe('—');
	});
	it('задержка 0 — «нет ответа», danger', () => {
		const r = subscriptionRowView(sub(), { ...ctx, activeDelayMs: 0 });
		expect(r.state.label).toContain('нет ответа');
		expect(r.state.tone).toBe('danger');
	});
	it('lastError — красным в «Обновлена» с текстом в title, не в активном сервере', () => {
		const r = subscriptionRowView(sub({ lastError: 'boom' }), ctx);
		expect(r.cells?.updated).toEqual({ text: '—', tone: 'danger', title: 'boom' });
		expect(r.state.title).toBeUndefined();
	});
	it('refreshHours 0 — «обновление выкл.»', () => {
		expect(subscriptionRowView(sub({ refreshHours: 0 }), ctx).typeSub).toBe('обновление выкл.');
	});
	it('isInline — «Группа»', () => {
		expect(subscriptionRowView(sub({ isInline: true }), ctx).type).toBe('Группа');
		expect(subscriptionRowView(sub(), ctx).type).toBe('Подписка');
	});
	it('ячейки и раскрытие', () => {
		const r = subscriptionRowView(sub(), { ...ctx, expanded: true });
		expect(r.cells).toEqual({ servers: '3', updated: '—' });
		expect(r.expand?.open).toBe(true);
	});
});

describe('canPickActive', () => {
	it('только selector', () => {
		expect(canPickActive(sub({ mode: 'fallback' }))).toBe(false);
		expect(canPickActive(sub({ mode: 'selector' }))).toBe(true);
	});
});

describe('serverGroupRowView', () => {
	it('порт и источники', () => {
		const g = {
			id: 'g1', label: 'G', tag: 'agg', inboundTag: 'i', listenPort: 7891, proxyIndex: 1,
			mode: 'urltest', useSubscriptionIds: ['s1'], enabled: true, memberCount: 5, members: [],
		} as SubscriptionGroup;
		const r = serverGroupRowView(g, [sub()], { busy: false, onopen: () => {}, ontoggle: () => {} });
		expect(r.cells?.port).toBe('7891');
		expect(r.cells?.from).toBe('Alpha');
		expect(r.cells?.servers).toBe('5');
		// У таблицы групп нет колонки состояния: поле только удовлетворяет типу.
		expect(r.state).toEqual({ label: '', tone: 'muted' });
	});
});

describe('matchingSubscriptions / matchingGroups', () => {
	const group = (over: Partial<SubscriptionGroup>): SubscriptionGroup =>
		({ id: 'g', label: 'Fast', tag: 'agg-1', ...over }) as SubscriptionGroup;

	it('подписки: пустой запрос — все; иначе по имени или серверу', () => {
		const subs = [sub(), sub({ id: 's2', label: 'Other', members: [], memberTags: [] })];
		expect(matchingSubscriptions(subs, '  ').map((x) => x.sub.id)).toEqual(['s1', 's2']);
		expect(matchingSubscriptions(subs, 'other').map((x) => x.sub.id)).toEqual(['s2']);
		expect(matchingSubscriptions(subs, 'b.example').map((x) => x.sub.id)).toEqual(['s1']);
		expect(matchingSubscriptions(subs, 'zzz')).toEqual([]);
	});

	it('группы: совпадение по label ИЛИ tag', () => {
		const groups = [group({}), group({ id: 'g2', label: 'Slow', tag: 'agg-2' })];
		expect(matchingGroups(groups, '').length).toBe(2);
		expect(matchingGroups(groups, 'fast').map((g) => g.id)).toEqual(['g']);
		expect(matchingGroups(groups, 'agg-2').map((g) => g.id)).toEqual(['g2']);
		expect(matchingGroups(groups, 'zzz')).toEqual([]);
	});
});
