import { describe, expect, it } from 'vitest';
import { legacyTunnelsHref } from './legacyRoutes';

const at = (href: string) => legacyTunnelsHref(new URL('http://r' + href));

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
