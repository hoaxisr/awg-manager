// Закладка прежней вкладки WARP-сканера (?tab=warpscout) уезжает на
// «Бесплатные VPN» в load — до монтирования «Инструментов».
import { describe, expect, it } from 'vitest';
import { isRedirect } from '@sveltejs/kit';
import { load } from './+page';

function run(href: string): unknown {
	const url = new URL(href, 'http://router');
	try {
		void load({ url } as Parameters<typeof load>[0]);
	} catch (e) {
		return e;
	}
	return undefined;
}

describe('/diagnostics load', () => {
	it('?tab=warpscout — 307 на /free-vpn', () => {
		const e = run('/diagnostics?tab=warpscout');
		expect(isRedirect(e) && { status: e.status, location: e.location }).toEqual({ status: 307, location: '/free-vpn' });
	});

	// «Облако через туннель» переехало на «Внешний доступ».
	it('?tab=keendns — 307 на /servers/external', () => {
		const e = run('/diagnostics?tab=keendns');
		expect(isRedirect(e) && { status: e.status, location: e.location }).toEqual({ status: 307, location: '/servers/external' });
	});

	it('прочие вкладки и пустой адрес — без переезда', () => {
		expect(run('/diagnostics?tab=checks')).toBeUndefined();
		expect(run('/diagnostics')).toBeUndefined();
	});
});
