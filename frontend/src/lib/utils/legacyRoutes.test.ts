import { describe, expect, it } from 'vitest';
import { legacySubscriptionsHref, legacyTunnelsHref } from './legacyRoutes';

const at = (href: string) => legacyTunnelsHref(new URL('http://r' + href));
const subsAt = (href: string) => legacySubscriptionsHref(new URL('http://r' + href));

describe('legacyTunnelsHref: закладки списка туннелей из 2.x', () => {
	it('параметры списка уезжают на /tunnels как есть', () => {
		expect(at('/?tab=subscriptions')).toBe('/tunnels?tab=subscriptions');
		expect(at('/?detail=abc')).toBe('/tunnels?detail=abc');
		expect(at('/?sbDetail=x#h')).toBe('/tunnels?sbDetail=x#h');
	});

	it('голый / и чужие параметры — «Обзор», без редиректа', () => {
		expect(at('/')).toBeNull();
		expect(at('/?foo=1')).toBeNull();
		expect(at('/settings?tab=x')).toBeNull();
	});
});

describe('legacySubscriptionsHref: вкладка подписок переехала на /subscriptions', () => {
	it('?tab=subscriptions уезжает на /subscriptions, прочие параметры — с ним', () => {
		expect(legacySubscriptionsHref(new URL('http://x/tunnels?tab=subscriptions&sbDetail=a'))).toBe('/subscriptions?sbDetail=a');
		expect(subsAt('/tunnels?tab=subscriptions')).toBe('/subscriptions');
		expect(subsAt('/tunnels?tab=subscriptions#h')).toBe('/subscriptions#h');
	});

	it('/?tab=subscriptions — через legacyTunnelsHref и далее', () => {
		const viaTunnels = at('/?tab=subscriptions');
		expect(viaTunnels && legacySubscriptionsHref(new URL(viaTunnels, 'http://r'))).toBe('/subscriptions');
	});

	it('прочие адреса — без редиректа', () => {
		expect(subsAt('/tunnels')).toBeNull();
		expect(subsAt('/tunnels?tab=awg')).toBeNull();
		expect(subsAt('/?tab=subscriptions')).toBeNull();
		expect(subsAt('/subscriptions')).toBeNull();
	});
});
